//! Synchronous worker-side decoding. Only immutable pixel data crosses into GTK.
use anyhow::{Context, Result, bail, ensure};
use gtk::{gdk_pixbuf::Pixbuf, glib::Bytes};
use std::{
    fs::File,
    io::{Read, Seek},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone)]
pub struct Preview {
    pub bytes: Bytes,
    pub width: i32,
    pub height: i32,
    pub stride: usize,
    pub alpha: bool,
    pub badge: Option<String>,
}

/// Cheap hint while binding. Actual badges depend on the source bytes.
pub fn is_video(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "gif" | "webm" | "mp4" | "m4v" | "mov" | "mkv" | "avi" | "ogv"
            )
        })
}

fn dimensions(width: i32, height: i32, max_pixels: i64) -> Result<()> {
    ensure!(
        (1..=32768).contains(&width)
            && (1..=32768).contains(&height)
            && i64::from(width) * i64::from(height) <= max_pixels,
        "Source dimensions {width} × {height} exceed safe decoding limits"
    );
    Ok(())
}

/// Pixel size from headers only. May start ffprobe, so never call it on GTK.
pub fn size(path: &Path) -> Option<(i32, i32)> {
    if let Some((_, w, h)) = Pixbuf::file_info(path) {
        return Some((w, h));
    }
    let mut text = String::new();
    run(
        "ffprobe",
        path,
        &[
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=p=0",
        ],
    )
    .ok()?
    .take(64)
    .read_to_string(&mut text)
    .ok()?;
    let (w, h) = text.lines().next()?.split_once(',')?;
    Some((w.parse().ok()?, h.trim_end_matches(',').parse().ok()?))
}

pub fn decode(path: &Path, size: i32) -> Result<Preview> {
    ensure!((1..=4096).contains(&size), "Invalid preview size");
    ensure!(path.is_file(), "Missing or nonregular media");
    let mut magic = [0; 12];
    File::open(path)?.read_exact(&mut magic)?;
    let webp = magic.starts_with(b"RIFF") && &magic[8..] == b"WEBP";
    let iso_still =
        &magic[4..8] == b"ftyp" && matches!(&magic[8..], b"avif" | b"heic" | b"heix" | b"mif1");
    let movie = magic.starts_with(b"GIF8")
        || magic.starts_with(b"\x1aE\xdf\xa3")
        || magic.starts_with(b"OggS")
        || &magic[8..] == b"AVI "
        || matches!(&magic[4..8], b"ftyp" | b"moov" | b"mdat" | b"wide");
    let (pixels, badge) = if webp || iso_still {
        // Many Linux hosts ship neither a WebP nor an AVIF Pixbuf loader.
        (poster(path, size)?.0, None)
    } else if movie {
        poster(path, size)?
    } else {
        ensure!(
            path.metadata()?.len() <= 128 << 20,
            "Still exceeds the input size limit"
        );
        let (format, w, h) = Pixbuf::file_info(path).context("Unsupported or damaged image")?;
        ensure!(
            matches!(
                format.name().as_deref(),
                Some("png" | "jpeg" | "webp" | "bmp" | "tiff" | "avif" | "heif")
            ),
            "Unsupported image format"
        );
        dimensions(w, h, 32_000_000)?;
        let edge = size.min(w.max(h));
        let image = Pixbuf::from_file_at_scale(path, edge, edge, true)?
            .apply_embedded_orientation()
            .context("Failed to orient image")?;
        (image, None)
    };
    ensure!(
        pixels.width().max(pixels.height()) <= size,
        "Decoder exceeded preview size"
    );
    Ok(Preview {
        bytes: pixels.read_pixel_bytes(),
        width: pixels.width(),
        height: pixels.height(),
        stride: pixels.rowstride() as usize,
        alpha: pixels.has_alpha(),
        badge,
    })
}

// Allow local containers only. Never let a playlist trigger network access.
// Use an unnamed file so even a full output pipe cannot block the timeout.
fn run(tool: &str, path: &Path, args: &[&str]) -> Result<File> {
    let mut output = tempfile::tempfile()?;
    let mut child = Command::new(tool)
        .args([
            "-v",
            "error",
            "-threads",
            "1",
            "-max_alloc",
            "134217728",
            "-max_pixels",
            "16000000",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            "webp_pipe,gif,matroska,webm,mov,mp4,m4a,3gp,3g2,mj2,avi,ogg",
            "-i",
        ])
        .arg(std::path::absolute(path)?)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(output.try_clone()?)
        .spawn()
        .with_context(|| format!("Cannot start {tool} for media previews"))?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "{tool} cannot read this file or codec");
            output.rewind()?;
            return Ok(output);
        }
        if start.elapsed() >= Duration::from_secs(8) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("{tool} timed out");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn duration_badge(seconds: f64) -> String {
    if !seconds.is_finite() || seconds <= 0. {
        return "▶".into();
    }
    let secs = seconds.round().max(1.) as u64;
    format!("{}:{:02}", secs / 60, secs % 60)
}

fn poster(path: &Path, size: i32) -> Result<(Pixbuf, Option<String>)> {
    let mut metadata = String::new();
    run(
        "ffprobe",
        path,
        &[
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height:format=duration",
            "-of",
            "default=nw=1",
        ],
    )?
    .take(1024)
    .read_to_string(&mut metadata)?;
    let value = |key| metadata.lines().find_map(|s| s.strip_prefix(key));
    let width: i32 = value("width=").context("No video width")?.parse()?;
    let height: i32 = value("height=").context("No video height")?.parse()?;
    dimensions(width, height, 16_000_000)?;
    let duration = value("duration=")
        .and_then(|s| s.parse().ok())
        .unwrap_or_default();
    let edge = size.min(width.max(height));
    let filter = format!("scale={edge}:{edge}:force_original_aspect_ratio=decrease");
    let frame = run(
        "ffmpeg",
        path,
        &[
            "-map",
            "0:v:0",
            "-frames:v",
            "1",
            "-vf",
            &filter,
            "-threads",
            "1",
            "-f",
            "image2pipe",
            "-c:v",
            "png",
            "pipe:1",
        ],
    )?;
    Ok((Pixbuf::from_read(frame)?, Some(duration_badge(duration))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk::gdk_pixbuf::Colorspace;

    #[test]
    fn bounded_still_ignores_misleading_extension() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("still.mp4");
        let source = Pixbuf::new(Colorspace::Rgb, true, 8, 80, 40).unwrap();
        source.fill(0x123456ff);
        source.savev(&path, "png", &[])?;
        assert!(is_video(&path));
        let preview = decode(&path, 24)?;
        assert_eq!((preview.width, preview.height), (24, 12));
        assert_eq!(preview.badge, None);
        assert!(preview.alpha && preview.stride >= 96);
        assert_eq!(&preview.bytes[..4], &[0x12, 0x34, 0x56, 0xff]);
        assert!(decode(&path, 4097).is_err());
        std::fs::write(&path, b"not a real media file")?;
        assert!(decode(&path, 24).is_err());
        Ok(())
    }

    #[test]
    fn rotates_jpeg_from_exif() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("portrait.jpg");
        let source = Pixbuf::new(Colorspace::Rgb, false, 8, 80, 40).unwrap();
        source.fill(0x123456ff);
        let mut jpeg = source.save_to_bufferv("jpeg", &[])?;
        // APP1 with a single little-endian Orientation entry, 90° clockwise.
        let exif = b"\xff\xe1\x00\x22Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        jpeg.splice(2..2, exif.iter().copied());
        std::fs::write(&path, jpeg)?;
        let preview = decode(&path, 24)?;
        assert_eq!((preview.width, preview.height), (12, 24));
        Ok(())
    }

    #[test]
    fn limits_and_badges() {
        assert!(dimensions(i32::MAX, i32::MAX, 32_000_000).is_err());
        assert!(dimensions(8000, 8000, 32_000_000).is_err());
        assert_eq!(duration_badge(61.2), "1:01");
        assert_eq!(duration_badge(f64::NAN), "▶");
    }

    #[test]
    fn gif_poster_if_ffmpeg_available() -> Result<()> {
        if ["ffmpeg", "ffprobe"]
            .iter()
            .any(|tool| Command::new(tool).arg("-version").output().is_err())
        {
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("animation.gif");
        let status = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=80x48:rate=5:duration=1",
            ])
            .arg(&path)
            .status()?;
        ensure!(status.success(), "Cannot generate test animation");
        let preview = decode(&path, 64)?;
        assert_eq!(preview.badge.as_deref(), Some("0:01"));
        assert_eq!((preview.width, preview.height), (64, 38));
        Ok(())
    }
}

#[test]
fn unavailable_decoder_is_recoverable() {
    let f = tempfile::NamedTempFile::new().unwrap();
    assert!(run("dragonstash-missing-decoder", f.path(), &[]).is_err());
    assert!(decode(f.path(), 512).is_err());
}
