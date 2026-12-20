//! Only append or replace a terminal metadata element. A remux can drop
//! private metadata, and moving media would invalidate offsets and cues.
use super::{Kind, Merge, be};
use anyhow::{Context, Result, ensure};
use std::str::from_utf8;

const XMP_UUID: &[u8] = b"\xbe\x7a\xcf\xcb\x97\xa9\x42\xe8\x9c\x71\x99\x94\x91\xe3\xaf\xac";

pub(super) struct Packet<'a> {
    prefix: &'a [u8],
    pub text: Option<&'a str>,
    // WebM segment size field: byte offset and encoded width.
    segment: Option<(usize, usize)>,
}

pub(super) fn locate(file: &[u8], format: Kind) -> Result<Packet<'_>> {
    if format == Kind::Webm {
        return webm(file);
    }
    let mut packet = Packet {
        prefix: file,
        text: None,
        segment: None,
    };
    let (mut movie, mut media) = (false, false);
    let mut at = 0;
    while at < file.len() {
        let (size, header) = match be(file, at)? {
            0 => anyhow::bail!("Open-ended MP4 box"),
            1 => (
                usize::try_from(u64::from_be_bytes(
                    file.get(at + 8..at + 16)
                        .context("Short MP4 box")?
                        .try_into()?,
                ))?,
                16,
            ),
            n => (n, 8),
        };
        ensure!(size >= header && size <= file.len() - at, "Invalid MP4 box");
        let body = &file[at + header..at + size];
        match &file[at + 4..at + 8] {
            b"ftyp" => ensure!(at == 0 && body.len() >= 8, "Invalid MP4 header"),
            b"moov" => movie = !body.is_empty(),
            b"mdat" => media |= !body.is_empty(),
            b"uuid" if body.starts_with(XMP_UUID) => {
                ensure!(at + size == file.len(), "Cannot move MP4 metadata");
                packet.prefix = &file[..at];
                packet.text = Some(from_utf8(&body[XMP_UUID.len()..])?);
            }
            _ => {}
        }
        at += size;
    }
    ensure!(movie && media, "Incomplete MP4");
    Ok(packet)
}

// EBML sizes use a leading marker bit; all remaining bits set means
// unknown length. Leave streaming files alone.
fn element<'a>(input: &mut &'a [u8]) -> Result<(&'a [u8], &'a [u8])> {
    let bytes = *input;
    let id_len = bytes.first().context("Missing EBML ID")?.leading_zeros() as usize + 1;
    ensure!(id_len <= 4, "Invalid EBML ID");
    let width = bytes
        .get(id_len)
        .context("Missing EBML size")?
        .leading_zeros() as usize
        + 1;
    ensure!(width <= 8, "Invalid EBML size");
    let start = id_len + width;
    let raw = bytes.get(id_len..start).context("Short EBML size")?;
    let mask = (1u64 << (7 * width)) - 1;
    let size = raw.iter().fold(0u64, |v, b| v << 8 | u64::from(*b)) & mask;
    ensure!(
        size < mask && size <= (bytes.len() - start) as u64,
        "Unbounded EBML element"
    );
    let end = start + size as usize;
    *input = &bytes[end..];
    Ok((&bytes[..id_len], &bytes[start..end]))
}

const TAGS: &[u8] = b"\x12\x54\xc3\x67";
const NAME: &[u8] = b"DRAGONSTASH_XMP";

// Recognize only our isolated Tags > Tag > (empty Targets, SimpleTag).
// Other Tags elements, including track-specific fields, stay byte-identical.
fn packet_text(mut tags: &[u8]) -> Option<&[u8]> {
    let (b"\x73\x73", mut tag) = element(&mut tags).ok()? else {
        return None;
    };
    let (b"\x63\xc0", []) = element(&mut tag).ok()? else {
        return None;
    };
    let (b"\x67\xc8", mut simple) = element(&mut tag).ok()? else {
        return None;
    };
    let (b"\x45\xa3", name) = element(&mut simple).ok()? else {
        return None;
    };
    let (b"\x44\x87", text) = element(&mut simple).ok()? else {
        return None;
    };
    (name == NAME && simple.is_empty() && tag.is_empty() && tags.is_empty()).then_some(text)
}

fn webm(file: &[u8]) -> Result<Packet<'_>> {
    let mut rest = file;
    let (id, mut header) = element(&mut rest)?;
    ensure!(id == b"\x1aE\xdf\xa3", "Missing EBML header");
    let mut webm = false;
    while !header.is_empty() {
        let (id, value) = element(&mut header)?;
        if id == b"\x42\x82" {
            ensure!(!webm && value == b"webm", "Not WebM");
            webm = true;
        }
    }
    let at = file.len() - rest.len() + 4;
    let (id, mut body) = element(&mut rest)?;
    ensure!(
        webm && id == b"\x18\x53\x80\x67" && rest.is_empty(),
        "Expected one WebM segment"
    );
    let width = file.len() - body.len() - at;
    let mut packet = Packet {
        prefix: file,
        text: None,
        segment: Some((at, width)),
    };
    let (mut tracks, mut cluster) = (false, false);
    while !body.is_empty() {
        let start = file.len() - body.len();
        let (id, value) = element(&mut body)?;
        match id {
            b"\xbf" => anyhow::bail!("Checksummed WebM segment"),
            b"\x16\x54\xae\x6b" => tracks = !value.is_empty(),
            b"\x1f\x43\xb6\x75" => cluster |= !value.is_empty(),
            TAGS if let Some(text) = packet_text(value) => {
                ensure!(body.is_empty(), "Cannot move WebM metadata");
                packet.prefix = &file[..start];
                packet.text = Some(from_utf8(text)?);
            }
            _ => {}
        }
    }
    ensure!(tracks && cluster, "Incomplete WebM");
    Ok(packet)
}

fn size_bytes(size: usize, width: usize) -> Result<Vec<u8>> {
    let marker = 1u64 << (7 * width);
    ensure!((size as u64) < marker - 1, "WebM size field too small");
    Ok((marker | size as u64).to_be_bytes()[8 - width..].to_vec())
}

fn wrap(id: &[u8], body: &[u8]) -> Result<Vec<u8>> {
    Ok([id, &size_bytes(body.len(), 4)?, body].concat())
}

impl Packet<'_> {
    pub(super) fn write(self, merge: Merge) -> Result<Vec<u8>> {
        let text = merge(self.text)?;
        let mut out = self.prefix.to_vec();
        if let Some((at, width)) = self.segment {
            let name = wrap(b"\x45\xa3", NAME)?;
            let value = wrap(b"\x44\x87", text.as_bytes())?;
            let simple = wrap(b"\x67\xc8", &[name, value].concat())?;
            let tag = wrap(b"\x73\x73", &[&b"\x63\xc0\x80"[..], &simple].concat())?;
            out.extend(wrap(TAGS, &tag)?);
            let size = size_bytes(out.len() - at - width, width)?;
            out[at..at + width].copy_from_slice(&size);
        } else {
            out.extend(u32::try_from(24 + text.len())?.to_be_bytes());
            out.extend(b"uuid");
            out.extend(XMP_UUID);
            out.extend(text.as_bytes());
        }
        Ok(out)
    }
}
