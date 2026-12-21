//! Worker-only thumbnail caches. Keys include the stash, revision, tier and pipeline.
use crate::media::Preview;
use anyhow::{Result, ensure};
use rustix::fs::{Mode, OFlags, open, statvfs};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    io::{Read, Write},
    os::fd::AsRawFd,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    time::SystemTime,
};
use tempfile::NamedTempFile;

const MAX_SIDE: i32 = 1024;
const MAX_FILE: u64 = 5 * 1024 * 1024;
const RESERVE: u64 = 64 * 1024 * 1024;

/// SHA-256 of the full description. Kept as bytes, since the disk index can
/// hold several hundred thousand of them.
type Key = [u8; 32];
fn hex(key: &Key) -> String {
    use std::fmt::Write;
    key.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}
/// Reads only the exact names that `hex` writes.
fn unhex(text: &str) -> Option<Key> {
    let mut key = [0; 32];
    if text.len() != 64 {
        return None;
    }
    for (byte, pair) in key.iter_mut().zip(text.as_bytes().chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    (hex(&key) == text).then_some(key)
}

#[derive(Default)]
struct Lru<T> {
    entries: HashMap<Key, (u64, u64, T)>,
    order: BTreeMap<u64, Key>,
    clock: u64,
    size: u64,
}

impl<T> Lru<T> {
    fn insert(&mut self, key: Key, size: u64, value: T) {
        self.remove(&key);
        self.clock += 1;
        self.size += size;
        self.order.insert(self.clock, key);
        self.entries.insert(key, (self.clock, size, value));
    }

    fn get(&mut self, key: &Key) -> Option<&T> {
        let (stamp, _, value) = self.entries.get_mut(key)?;
        self.order.remove(stamp);
        self.clock += 1;
        *stamp = self.clock;
        self.order.insert(*stamp, *key);
        Some(value)
    }

    fn remove(&mut self, key: &Key) {
        if let Some((stamp, size, _)) = self.entries.remove(key) {
            self.size -= size;
            self.order.remove(&stamp);
        }
    }

    fn trim(&mut self, limit: u64, mut evict: impl FnMut(&Key) -> Result<()>) -> Result<()> {
        while self.size > limit {
            let key = *self.order.first_key_value().unwrap().1;
            evict(&key)?;
            self.remove(&key);
        }
        Ok(())
    }
}

struct Disk {
    // Pin the private directory so a replaced path cannot redirect clearing.
    _directory: File,
    root: PathBuf,
    index: Lru<()>,
}

impl Disk {
    fn open(root: &Path) -> Result<Self> {
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(root)?;
        let directory = File::from(open(
            root,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let meta = directory.metadata()?;
        ensure!(
            meta.mode() & 0o077 == 0 && meta.uid() == fs::metadata("/proc/self")?.uid(),
            "Cache requires a private directory"
        );
        let root = PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()));
        let mut files = vec![];
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_str().and_then(|n| n.strip_suffix(".dswp"));
            let Some(key) = name.and_then(unhex) else {
                continue;
            };
            if entry.file_type()?.is_file() {
                let meta = entry.metadata()?;
                files.push((meta.modified()?, key, meta.len().max(1)));
            }
        }
        files.sort_unstable();
        let mut index = Lru::default();
        for (_, key, size) in files {
            index.insert(key, size, ());
        }
        Ok(Self {
            _directory: directory,
            root,
            index,
        })
    }

    fn trim(&mut self, cap: u64) -> Result<()> {
        self.index.trim(cap, |key| unlink(&self.root, key))
    }

    fn read(&mut self, key: &Key) -> Option<Preview> {
        self.index.get(key)?;
        let name = hex(key);
        let path = self.root.join(format!("{name}.dswp"));
        let read = || -> Option<Preview> {
            let file = File::from(
                open(
                    &path,
                    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .ok()?,
            );
            let meta = file.metadata().ok()?;
            if !meta.is_file() || meta.len() > MAX_FILE {
                return None;
            }
            let mut data = Vec::new();
            (&file).take(MAX_FILE).read_to_end(&mut data).ok()?;
            let preview = decode(&name, &data)?;
            let _ = file.set_modified(SystemTime::now());
            Some(preview)
        };
        let result = read();
        if result.is_none() && unlink(&self.root, key).is_ok() {
            self.index.remove(key);
        }
        result
    }

    fn write(&mut self, key: Key, preview: &Preview, cap: u64) -> Result<()> {
        if self.index.get(&key).is_some() {
            return Ok(());
        }
        let Some(data) = encode(&hex(&key), preview) else {
            return Ok(());
        };
        let size = data.len() as u64;
        if size > cap || size > MAX_FILE {
            return Ok(());
        }
        let space = statvfs(&self.root)?;
        let free = space.f_bavail.saturating_mul(space.f_frsize);
        if free < RESERVE + size {
            return Ok(());
        }
        self.trim(cap - size)?;
        let mut temp = NamedTempFile::new_in(&self.root)?;
        temp.write_all(&data)?;
        temp.persist(self.root.join(format!("{}.dswp", hex(&key))))?;
        self.index.insert(key, size, ());
        Ok(())
    }
}

fn unlink(root: &Path, key: &Key) -> Result<()> {
    match fs::remove_file(root.join(format!("{}.dswp", hex(key)))) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
        _ => Ok(()),
    }
}

pub struct Cache {
    root: PathBuf,
    ram: Lru<Preview>,
    disk: Option<Disk>,
    ram_cap: usize,
    disk_cap: u64,
}

impl Cache {
    pub fn new(root: PathBuf, ram: usize, disk: u64) -> Self {
        let mut cache = Self {
            root,
            ram: Lru {
                entries: HashMap::new(),
                order: BTreeMap::new(),
                clock: 0,
                size: 0,
            },
            disk: None,
            ram_cap: 0,
            disk_cap: 0,
        };
        cache.resize(ram, disk);
        cache
    }

    pub fn resize(&mut self, ram: usize, disk: u64) {
        self.ram_cap = ram;
        self.disk_cap = disk;
        let _ = self.ram.trim(ram as u64, |_| Ok(()));
        if self.disk.is_none() && (disk > 0 || self.root.exists()) {
            self.disk = Disk::open(&self.root).ok();
        }
        if let Some(storage) = &mut self.disk {
            let _ = storage.trim(disk);
        }
    }

    pub fn usage(&self) -> (usize, u64) {
        (
            self.ram.size as usize,
            self.disk.as_ref().map_or(0, |d| d.index.size),
        )
    }

    pub fn clear(&mut self) -> Result<()> {
        self.ram.trim(0, |_| Ok(()))?;
        if self.disk.is_none() && self.root.exists() {
            self.disk = Some(Disk::open(&self.root)?);
        }
        if let Some(storage) = &mut self.disk {
            storage.trim(0)?;
        }
        Ok(())
    }

    pub fn get(&mut self, key: &str) -> Option<Preview> {
        let key: Key = Sha256::digest(key.as_bytes()).into();
        if let Some(p) = self.ram.get(&key) {
            if let Some(storage) = &mut self.disk {
                storage.index.get(&key);
            }
            return Some(p.clone());
        }
        if self.disk_cap == 0 {
            return None;
        }
        let p = self.disk.as_mut()?.read(&key)?;
        self.remember(key, &p);
        Some(p)
    }

    pub fn put(&mut self, key: &str, p: &Preview) {
        let key: Key = Sha256::digest(key.as_bytes()).into();
        self.remember(key, p);
        if self.disk_cap > 0
            && let Some(storage) = &mut self.disk
        {
            let _ = storage.write(key, p, self.disk_cap);
        }
    }

    /// Free the copy in memory. The one on disk stays.
    pub fn release(&mut self, key: &str) {
        self.ram.remove(&Sha256::digest(key.as_bytes()).into());
    }

    fn remember(&mut self, key: Key, p: &Preview) {
        let size = p.bytes.len();
        if size > 0 && size <= self.ram_cap {
            self.ram.insert(key, size as u64, p.clone());
            let _ = self.ram.trim(self.ram_cap as u64, |_| Ok(()));
        }
    }
}

// The system codec supports both RGB and RGBA without GTK initialization.
#[link(name = "webp")]
unsafe extern "C" {
    fn WebPEncodeRGB(
        input: *const u8,
        w: i32,
        h: i32,
        stride: i32,
        quality: f32,
        out: *mut *mut u8,
    ) -> usize;
    fn WebPEncodeRGBA(
        input: *const u8,
        w: i32,
        h: i32,
        stride: i32,
        quality: f32,
        out: *mut *mut u8,
    ) -> usize;
    fn WebPFree(ptr: *mut std::ffi::c_void);
    fn WebPGetInfo(data: *const u8, len: usize, w: *mut i32, h: *mut i32) -> i32;
    fn WebPDecodeRGBInto(
        data: *const u8,
        len: usize,
        out: *mut u8,
        capacity: usize,
        stride: i32,
    ) -> *mut u8;
    fn WebPDecodeRGBAInto(
        data: *const u8,
        len: usize,
        out: *mut u8,
        capacity: usize,
        stride: i32,
    ) -> *mut u8;
}

fn valid_size(w: i32, h: i32) -> bool {
    (1..=MAX_SIDE).contains(&w) && (1..=MAX_SIDE).contains(&h)
}

// DSW1 | alpha | badge length | badge | WebP | SHA256(key + preceding bytes)
fn encode(key: &str, p: &Preview) -> Option<Vec<u8>> {
    if !valid_size(p.width, p.height) {
        return None;
    }
    let stride = i32::try_from(p.stride).ok()?;
    let row = p.width as usize * if p.alpha { 4 } else { 3 };
    if p.stride < row
        || p.stride
            .checked_mul(p.height as usize - 1)?
            .checked_add(row)?
            > p.bytes.len()
    {
        return None;
    }
    let badge = p.badge.as_deref().unwrap_or("").as_bytes();
    let mut data = b"DSW1".to_vec();
    data.push(p.alpha as u8);
    data.push(badge.len().try_into().ok()?);
    data.extend_from_slice(badge);
    let codec = if p.alpha {
        WebPEncodeRGBA
    } else {
        WebPEncodeRGB
    };
    let mut ptr = std::ptr::null_mut();
    // SAFETY: Each row, including the final unpadded row, fits in the owned bytes.
    // libwebp returns a buffer of exactly len bytes, released with WebPFree.
    unsafe {
        let len = codec(
            p.bytes.as_ref().as_ptr(),
            p.width,
            p.height,
            stride,
            85.,
            &mut ptr,
        );
        if ptr.is_null() {
            return None;
        }
        data.extend_from_slice(std::slice::from_raw_parts(ptr, len));
        WebPFree(ptr.cast());
    }
    let digest = Sha256::new()
        .chain_update(key)
        .chain_update(&data)
        .finalize();
    data.extend_from_slice(&digest);
    Some(data)
}

fn decode(key: &str, bytes: &[u8]) -> Option<Preview> {
    let (body, digest) = bytes.split_at(bytes.len().checked_sub(32)?);
    if !body.starts_with(b"DSW1")
        || Sha256::new()
            .chain_update(key)
            .chain_update(body)
            .finalize()[..]
            != *digest
    {
        return None;
    }
    let alpha = *body.get(4)? == 1;
    let n = *body.get(5)? as usize;
    let badge = std::str::from_utf8(body.get(6..6 + n)?).ok()?;
    let data = &body[6 + n..];
    let (mut width, mut height) = (0, 0);
    // SAFETY: Input is a live slice with the exact length passed to libwebp.
    if unsafe { WebPGetInfo(data.as_ptr(), data.len(), &mut width, &mut height) } == 0
        || !valid_size(width, height)
    {
        return None;
    }
    let stride = width as usize * if alpha { 4 } else { 3 };
    let mut pixels = vec![0u8; stride * height as usize];
    let codec = if alpha {
        WebPDecodeRGBAInto
    } else {
        WebPDecodeRGBInto
    };
    // SAFETY: Dimensions are bounded above, and the decoder receives our output capacity.
    if unsafe {
        codec(
            data.as_ptr(),
            data.len(),
            pixels.as_mut_ptr(),
            pixels.len(),
            stride as i32,
        )
    }
    .is_null()
    {
        return None;
    }
    Some(Preview {
        bytes: gtk::glib::Bytes::from_owned(pixels),
        width,
        height,
        stride,
        alpha,
        badge: (!badge.is_empty()).then(|| badge.to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    fn sample() -> Preview {
        Preview {
            bytes: gtk::glib::Bytes::from_owned(vec![90u8; 16]),
            width: 2,
            height: 2,
            stride: 8,
            alpha: true,
            badge: Some("0:23".into()),
        }
    }

    #[test]
    fn ram_is_byte_limited_and_disk_can_be_disabled() -> Result<()> {
        let temp = tempdir()?;
        let root = temp.path().join("thumbs");
        let mut cache = Cache::new(root.clone(), 32, 0);
        cache.put("a", &sample());
        cache.put("b", &sample());
        assert!(cache.get("a").is_some());
        cache.put("c", &sample());
        assert!(cache.get("b").is_none());
        assert_eq!(cache.usage(), (32, 0));
        cache.release("a");
        assert!(cache.get("a").is_none() && cache.get("c").is_some());
        assert_eq!(cache.usage(), (16, 0));
        cache.resize(4, 0);
        cache.put("too big", &sample());
        assert_eq!(cache.usage(), (0, 0));
        assert!(!root.exists());
        Ok(())
    }

    #[test]
    fn persisted_webp_lru_and_corruption() -> Result<()> {
        let temp = tempdir()?;
        let root = temp.path().join("thumbs");
        let mut cache = Cache::new(root.clone(), 0, 1 << 20);
        cache.put("a", &sample());
        let size = cache.usage().1;
        assert!(size > 0);
        cache.resize(0, 2 * size);
        cache.put("b", &sample());
        assert!(cache.get("a").is_some());
        cache.put("c", &sample());
        assert!(cache.get("b").is_none());
        drop(cache);
        let mut cache = Cache::new(root.clone(), 0, 2 * size);
        let hit = cache.get("a").unwrap();
        assert_eq!(hit.badge.as_deref(), Some("0:23"));
        assert_eq!(
            (hit.alpha, hit.width, hit.height, hit.stride),
            (true, 2, 2, 8)
        );
        let path = root.join(format!("{:x}.dswp", Sha256::digest("a")));
        assert_eq!(path.metadata()?.mode() & 0o077, 0);
        let mut data = fs::read(&path)?;
        assert_eq!(&data[10..14], b"RIFF");
        data[8] ^= 1;
        fs::write(&path, data)?;
        assert!(cache.get("a").is_none());
        assert!(!path.exists());
        cache.put("a", &sample());
        assert!(cache.get("a").is_some());
        cache.resize(0, 0);
        assert_eq!(cache.usage(), (0, 0));
        Ok(())
    }

    #[test]
    fn clear_keeps_originals_and_skips_links() -> Result<()> {
        let temp = tempdir()?;
        let root = temp.path().join("thumbs");
        let mut cache = Cache::new(root.clone(), 100, 1 << 20);
        cache.put("../outside", &sample());
        let keep = root.join("original.webp");
        fs::write(&keep, b"original")?;
        let link = root.join(format!("{:x}.dswp", Sha256::digest("link")));
        std::os::unix::fs::symlink(&keep, &link)?;
        cache.clear()?;
        assert_eq!(cache.usage(), (0, 0));
        assert!(link.is_symlink());
        assert_eq!(fs::read(keep)?, b"original");
        Ok(())
    }

    #[test]
    fn rgb_with_row_padding_and_invalid_layout() {
        let mut p = sample();
        p.alpha = false;
        p.bytes = gtk::glib::Bytes::from_owned(vec![100u8; 14]);
        let encoded = encode("key", &p).unwrap();
        let decoded = decode("key", &encoded).unwrap();
        assert_eq!((decoded.stride, decoded.bytes.len()), (6, 12));
        assert!(decode("wrong key", &encoded).is_none());
        p.stride = 9;
        assert!(encode("key", &p).is_none());
        p.stride = 1;
        assert!(encode("key", &p).is_none());
    }
}
