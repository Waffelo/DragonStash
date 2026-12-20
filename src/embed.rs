//! Writes XMP without changing encoded media.
mod video;
use anyhow::{Context, Result, bail, ensure};

const RDF_END: &str = "</rdf:RDF>";
const OURS: &str =
    r#"<rdf:Description rdf:about="" xmlns:dragonstash="urn:dragonstash:metadata:1.0#""#;
const OURS_END: &str = "</rdf:Description>";
const JPEG_XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const PNG_XMP: &[u8] = b"XML:com.adobe.xmp\0";
const GIF_XMP: &[u8] = b"\x21\xff\x0bXMP DataXMP";
/// Length of the fixed bytes that let GIF readers skip raw XMP.
const GIF_TRAILER: usize = 258;

pub struct Facts {
    /// Category and name.
    pub tags: Vec<(String, String)>,
    /// Unknown for files the user imported.
    pub post: Option<i64>,
    pub link: Option<String>,
    /// Checksum of the file as the provider sent it.
    pub checksum: Option<String>,
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}
fn bag(name: &str, items: impl Iterator<Item = String>) -> String {
    let items: String = items
        .map(|i| format!("<rdf:li>{}</rdf:li>", escape(&i)))
        .collect();
    format!("<{name}><rdf:Bag>{items}</rdf:Bag></{name}>")
}

/// Receives the XMP found in a file and returns the one to store.
type Merge<'a> = &'a mut dyn FnMut(Option<&str>) -> Result<String>;

/// What a file says about itself.
#[derive(Debug, Default, PartialEq)]
pub struct Found {
    /// Set only for a block written by DragonStash.
    pub program: Option<String>,
    pub post: Option<String>,
    pub link: Option<String>,
    pub checksum: Option<String>,
    pub tags: Vec<(String, String)>,
    /// Standard keywords, whoever wrote them.
    pub keywords: Vec<String>,
    pub raw: String,
}
fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}
fn field<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&format!("</{name}>"))?;
    Some(&text[start..start + end])
}
fn items(text: &str, name: &str) -> Vec<String> {
    field(text, name)
        .into_iter()
        .flat_map(|list| list.split("<rdf:li>").skip(1))
        .filter_map(|i| Some(unescape(i.split_once("</rdf:li>")?.0)))
        .collect()
}
/// Metadata inside a file, or None if it has none.
pub fn read(file: &[u8]) -> Result<Option<Found>> {
    let mut raw = None;
    if let Some(format @ (Kind::Mp4 | Kind::Webm)) = kind(file) {
        raw = video::locate(file, format)?.text.map(str::to_owned);
    } else {
        // The rewritten copy is thrown away, only the old text matters.
        Facts::rewrite(file, &mut |old| {
            raw = old.map(str::to_owned);
            Ok(String::new())
        })?;
    }
    Ok(raw.map(|raw| {
        let one = |name: &str| field(&raw, &format!("dragonstash:{name}")).map(unescape);
        Found {
            program: one("Program"),
            post: one("PostId"),
            link: one("Source"),
            checksum: one("OriginalChecksum"),
            tags: items(&raw, "dragonstash:Tags")
                .iter()
                .filter_map(|t| t.split_once(':'))
                .map(|(g, n)| (g.to_owned(), n.to_owned()))
                .collect(),
            keywords: items(&raw, "dc:subject"),
            raw: raw.clone(),
        }
    }))
}

impl Facts {
    /// Our own block. `keywords` adds the standard field other apps read.
    pub fn block(&self, keywords: bool) -> String {
        let mut s = format!(
            r#"{OURS} xmlns:dc="http://purl.org/dc/elements/1.1/"><dragonstash:Program>DragonStash</dragonstash:Program>"#
        );
        if let Some(post) = self.post {
            s += &format!("<dragonstash:PostId>{post}</dragonstash:PostId>");
        }
        if let Some(sum) = &self.checksum {
            s += &format!(
                "<dragonstash:OriginalChecksum>{}</dragonstash:OriginalChecksum>",
                escape(sum)
            );
        }
        if let Some(link) = &self.link {
            s += &format!("<dragonstash:Source>{}</dragonstash:Source>", escape(link));
        }
        let grouped = self
            .tags
            .iter()
            .map(|(group, name)| format!("{group}:{name}"));
        s += &bag("dragonstash:Tags", grouped);
        if keywords {
            s += &bag("dc:subject", self.tags.iter().map(|t| t.1.clone()));
        }
        s + OURS_END
    }
    /// The XMP to store, keeping whatever another program wrote.
    fn merge(&self, old: Option<&str>) -> Result<String> {
        let Some(old) = old else {
            return Ok(format!(
                "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">{}{RDF_END}</x:xmpmeta><?xpacket end=\"w\"?>",
                self.block(true)
            ));
        };
        let mut text = old.to_owned();
        if let Some(i) = text.find(OURS) {
            let n = text[i..].find(OURS_END).context("Damaged tag block")?;
            text.replace_range(i..i + n + OURS_END.len(), "");
        }
        let at = text.rfind(RDF_END).context("Unknown metadata layout")?;
        // A file may list its own keywords only once.
        let block = self.block(!text.contains("dc:subject"));
        text.insert_str(at, &block);
        Ok(text)
    }
    pub fn written_in(&self, file: &[u8]) -> bool {
        if let Some(format @ (Kind::Mp4 | Kind::Webm)) = kind(file) {
            return video::locate(file, format)
                .ok()
                .and_then(|packet| packet.text)
                .is_some_and(|text| {
                    text.contains(&self.block(true)) || text.contains(&self.block(false))
                });
        }
        let has = |block: String| file.windows(block.len()).any(|w| w == block.as_bytes());
        has(self.block(true)) || has(self.block(false))
    }
    /// The whole file with these tags inside.
    pub fn write(&self, file: &[u8]) -> Result<Vec<u8>> {
        Self::rewrite(file, &mut |old| self.merge(old))
    }
    fn rewrite(file: &[u8], merge: Merge) -> Result<Vec<u8>> {
        match kind(file) {
            Some(Kind::Png) => Self::png(file, merge),
            Some(Kind::Jpeg) => Self::jpeg(file, merge),
            Some(Kind::Webp) => Self::webp(file, merge),
            Some(Kind::Gif) => Self::gif(file, merge),
            Some(format @ (Kind::Mp4 | Kind::Webm)) => video::locate(file, format)?.write(merge),
            None => bail!("This format cannot hold tags"),
        }
    }

    fn png(file: &[u8], merge: Merge) -> Result<Vec<u8>> {
        let (mut at, mut old, mut rest) = (8, None, vec![]);
        loop {
            let size = be(file, at)?;
            let end = at + 12 + size;
            let chunk = file.get(at..end).context("Damaged PNG")?;
            let data = &chunk[8..8 + size];
            if &chunk[4..8] == b"iTXt" && data.starts_with(PNG_XMP) {
                ensure!(
                    data.get(PNG_XMP.len()) == Some(&0),
                    "Compressed metadata is left alone"
                );
                // Two flag bytes, then language and translated keyword.
                let mut body = &data[PNG_XMP.len() + 2..];
                for _ in 0..2 {
                    let i = body.iter().position(|b| *b == 0).context("Damaged PNG")?;
                    body = &body[i + 1..];
                }
                old = Some(std::str::from_utf8(body)?);
            } else {
                rest.extend_from_slice(chunk);
            }
            at = end;
            if &chunk[4..8] == b"IEND" {
                break;
            }
        }
        // The header chunk is always 25 bytes and comes first.
        ensure!(rest.get(4..8) == Some(b"IHDR"), "Damaged PNG");
        let mut body = b"iTXt".to_vec();
        body.extend_from_slice(PNG_XMP);
        body.extend_from_slice(&[0; 4]);
        body.extend_from_slice(merge(old)?.as_bytes());
        let mut out = file[..8].to_vec();
        out.extend_from_slice(&rest[..25]);
        out.extend_from_slice(&(body.len() as u32 - 4).to_be_bytes());
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc(&body).to_be_bytes());
        out.extend_from_slice(&rest[25..]);
        out.extend_from_slice(&file[at..]);
        Ok(out)
    }

    fn jpeg(file: &[u8], merge: Merge) -> Result<Vec<u8>> {
        let (mut at, mut old) = (2, None);
        let mut head = file[..2].to_vec();
        let (mut insert, mut leading) = (2, true);
        loop {
            ensure!(file.get(at) == Some(&0xff), "Damaged JPEG");
            let marker = *file.get(at + 1).context("Damaged JPEG")?;
            if marker == 0xff {
                at += 1;
                continue;
            }
            if marker == 0xda || marker == 0xd9 {
                break;
            }
            let size = file.get(at + 2..at + 4).context("Damaged JPEG")?;
            let end = at + 2 + u16::from_be_bytes([size[0], size[1]]) as usize;
            let segment = file.get(at..end).context("Damaged JPEG")?;
            ensure!(segment.len() >= 4, "Damaged JPEG");
            if marker == 0xe1 && segment[4..].starts_with(JPEG_XMP) {
                old = Some(std::str::from_utf8(&segment[4 + JPEG_XMP.len()..])?);
            } else {
                head.extend_from_slice(segment);
                // Stay behind the JFIF and Exif headers.
                leading &= marker == 0xe0 || segment[4..].starts_with(b"Exif\0");
                if leading {
                    insert = head.len();
                }
            }
            at = end;
        }
        let text = merge(old)?;
        let size = 2 + JPEG_XMP.len() + text.len();
        let size = u16::try_from(size).context("Too many tags for a JPEG")?;
        let mut out = head[..insert].to_vec();
        out.extend_from_slice(&[0xff, 0xe1]);
        out.extend_from_slice(&size.to_be_bytes());
        out.extend_from_slice(JPEG_XMP);
        out.extend_from_slice(text.as_bytes());
        out.extend_from_slice(&head[insert..]);
        out.extend_from_slice(&file[at..]);
        Ok(out)
    }

    fn webp(file: &[u8], merge: Merge) -> Result<Vec<u8>> {
        let end = 8 + le(file, 4)?;
        ensure!(end <= file.len(), "Damaged WebP");
        let (mut at, mut old, mut body) = (12, None, vec![]);
        while at + 8 <= end {
            let size = le(file, at + 4)?;
            let data = file.get(at + 8..at + 8 + size).context("Damaged WebP")?;
            let next = (at + 8 + size + size % 2).min(file.len());
            if &file[at..at + 4] == b"XMP " {
                old = Some(std::str::from_utf8(data)?);
            } else {
                body.extend_from_slice(&file[at..next]);
                if body.len() % 2 == 1 {
                    body.push(0);
                }
            }
            at = next;
        }
        if !body.starts_with(b"VP8X") {
            // Plain files need the extended header before they can hold XMP.
            let d = body.get(8..).context("Damaged WebP")?;
            let (w, h, alpha) = if body.starts_with(b"VP8L") {
                let bits = le(d, 1)? as u32;
                (bits & 0x3fff, bits >> 14 & 0x3fff, bits >> 28 & 1 == 1)
            } else {
                ensure!(
                    body.starts_with(b"VP8 ") && d.get(3..6) == Some(b"\x9d\x01\x2a"),
                    "Damaged WebP"
                );
                let bits = le(d, 6)? as u32;
                let (w, h) = (bits & 0x3fff, bits >> 16 & 0x3fff);
                ensure!(w > 0 && h > 0, "Damaged WebP");
                (w - 1, h - 1, false)
            };
            let mut head = b"VP8X\x0a\0\0\0".to_vec();
            head.extend_from_slice(&[if alpha { 0x10 } else { 0 }, 0, 0, 0]);
            head.extend_from_slice(&w.to_le_bytes()[..3]);
            head.extend_from_slice(&h.to_le_bytes()[..3]);
            body.splice(0..0, head);
        }
        *body.get_mut(8).context("Damaged WebP")? |= 0x04;
        let text = merge(old)?;
        body.extend_from_slice(b"XMP ");
        body.extend_from_slice(&(text.len() as u32).to_le_bytes());
        body.extend_from_slice(text.as_bytes());
        if text.len() % 2 == 1 {
            body.push(0);
        }
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(body.len() as u32 + 4).to_le_bytes());
        out.extend_from_slice(b"WEBP");
        out.extend(body);
        Ok(out)
    }

    fn gif(file: &[u8], merge: Merge) -> Result<Vec<u8>> {
        let byte = |i: usize| file.get(i).copied().context("Damaged GIF");
        let table = |flags: u8| {
            if flags & 0x80 == 0 {
                0
            } else {
                3 << ((flags & 7) + 1)
            }
        };
        let skip = |mut at: usize| -> Result<usize> {
            loop {
                let n = byte(at)? as usize;
                at += n + 1;
                if n == 0 {
                    return Ok(at);
                }
            }
        };
        let mut at = 13 + table(byte(10)?);
        let mut out = file.get(..at).context("Damaged GIF")?.to_vec();
        // Extensions need the newer version number.
        out[4] = b'9';
        let mut old = None;
        loop {
            let end = match byte(at)? {
                0x3b => break,
                0x21 => skip(at + 2)?,
                0x2c => skip(at + 11 + table(byte(at + 9)?))?,
                _ => bail!("Damaged GIF"),
            };
            let part = file.get(at..end).context("Damaged GIF")?;
            if part.starts_with(GIF_XMP) {
                ensure!(
                    old.is_none()
                        && part.len() >= GIF_XMP.len() + GIF_TRAILER
                        && part[part.len() - GIF_TRAILER..]
                            .iter()
                            .copied()
                            .eq(std::iter::once(1).chain((0..=255).rev()).chain([0])),
                    "Unexpected GIF metadata"
                );
                let text = &part[GIF_XMP.len()..part.len() - GIF_TRAILER];
                old = Some(std::str::from_utf8(text)?);
            } else {
                out.extend_from_slice(part);
            }
            at = end;
        }
        out.extend_from_slice(GIF_XMP);
        out.extend_from_slice(merge(old)?.as_bytes());
        out.push(1);
        out.extend((0..=255).rev());
        out.push(0);
        out.extend_from_slice(&file[at..]);
        Ok(out)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Png,
    Jpeg,
    Webp,
    Gif,
    Mp4,
    Webm,
}
/// Formats that can hold tags, from the first twelve bytes.
pub fn kind(head: &[u8]) -> Option<Kind> {
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(Kind::Png)
    } else if head.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(Kind::Jpeg)
    } else if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        Some(Kind::Webp)
    } else if head.starts_with(b"GIF8") {
        Some(Kind::Gif)
    } else if head.starts_with(b"\x1aE\xdf\xa3") {
        Some(Kind::Webm)
    } else if head.get(4..8) == Some(b"ftyp")
        && matches!(
            head.get(8..12),
            Some(b"isom" | b"mp41" | b"mp42" | b"avc1" | b"M4V " | [b'i', b's', b'o', b'0'..=b'9'])
        )
    {
        Some(Kind::Mp4)
    } else {
        None
    }
}
fn word(file: &[u8], at: usize) -> Result<[u8; 4]> {
    let bytes = file.get(at..at + 4).context("The file ends early")?;
    Ok(bytes.try_into()?)
}
fn be(file: &[u8], at: usize) -> Result<usize> {
    Ok(u32::from_be_bytes(word(file, at)?) as usize)
}
fn le(file: &[u8], at: usize) -> Result<usize> {
    Ok(u32::from_le_bytes(word(file, at)?) as usize)
}
/// Checksum used by PNG chunks.
fn crc(data: &[u8]) -> u32 {
    !data.iter().fold(u32::MAX, |sum, b| {
        (0..8).fold(sum ^ u32::from(*b), |c, _| {
            (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::Path, process::Command};

    fn facts(tag: &str) -> Facts {
        Facts {
            tags: vec![
                ("artist".into(), "a&b".into()),
                ("general".into(), tag.into()),
            ],
            post: Some(42),
            link: Some("https://e621.net/posts/42".into()),
            checksum: Some("abc".into()),
        }
    }
    fn ffmpeg(args: &[&str], path: &Path, after: &[&str]) -> Vec<u8> {
        let out = Command::new("ffmpeg")
            .args(["-v", "error", "-y"])
            .args(args)
            .arg(path)
            .args(after)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }

    #[test]
    fn tags_go_in_and_every_frame_stays_the_same() -> Result<()> {
        assert_eq!(crc(b"123456789"), 0xcbf4_3926);
        let dir = tempfile::tempdir()?;
        let still = ["-f", "lavfi", "-i", "testsrc2=s=65x47", "-frames:v", "1"];
        let moving = ["-f", "lavfi", "-i", "testsrc2=s=64x48:r=5:d=1"];
        let movie = [
            &moving[..],
            &[
                "-f",
                "lavfi",
                "-i",
                "sine=duration=1",
                "-metadata",
                "title=Foreign title",
            ],
        ]
        .concat();
        let lossless = [&still[..], &["-lossless", "1", "-pix_fmt", "bgra"]].concat();
        for (name, args) in [
            ("a.png", &still[..]),
            ("a.jpg", &still[..]),
            ("a.webp", &still[..]),
            ("b.webp", &lossless[..]),
            ("a.gif", &moving[..]),
            ("a.mp4", &movie[..]),
            ("a.webm", &movie[..]),
        ] {
            let path = dir.path().join(name);
            ffmpeg(args, &path, &[]);
            let frames = || ffmpeg(&["-i"], &path, &["-f", "framemd5", "-"]);
            let (plain, before) = (std::fs::read(&path)?, frames());
            assert_eq!(kind(&plain[..12]), kind(&plain));
            if name == "a.gif" {
                assert_eq!(
                    String::from_utf8_lossy(&before)
                        .lines()
                        .filter(|l| !l.starts_with('#'))
                        .count(),
                    5
                );
            }
            let first = facts("sky").write(&plain)?;
            assert!(facts("sky").written_in(&first) && !facts("sky").written_in(&plain));
            std::fs::write(&path, &first)?;
            if let Some(keep) = std::env::var_os("DRAGONSTASH_SAMPLES") {
                std::fs::write(Path::new(&keep).join(name), &first)?;
            }
            assert_eq!(before, frames(), "{name}");
            if matches!(kind(&plain), Some(Kind::Mp4 | Kind::Webm)) {
                assert!(facts("sun").write(&first[..first.len() - 1]).is_err());
                if name == "a.mp4" {
                    assert!(first.starts_with(&plain));
                } else {
                    let mut matroska = plain.clone();
                    let at = plain.windows(4).position(|w| w == b"webm").unwrap();
                    matroska[at..at + 4].copy_from_slice(b"mkv!");
                    assert!(facts("sky").write(&matroska).is_err());
                }
                let info = Command::new("ffprobe")
                    .args([
                        "-v",
                        "error",
                        "-show_entries",
                        "format_tags=title:stream=codec_type",
                    ])
                    .arg(&path)
                    .output()?;
                let info = String::from_utf8(info.stdout)?;
                assert!(
                    info.contains("Foreign title")
                        && info.contains("audio")
                        && info.contains("video"),
                    "{name}: {info}"
                );
            } else {
                assert!(crate::media::decode(&path, 64).is_ok(), "{name}");
            }
            let found = read(&first)?.unwrap();
            assert_eq!(found.program.as_deref(), Some("DragonStash"));
            assert_eq!(found.post.as_deref(), Some("42"));
            assert_eq!(found.link, facts("sky").link);
            assert_eq!(found.checksum, facts("sky").checksum);
            assert_eq!(found.tags, facts("sky").tags, "{name}");
            assert_eq!(found.keywords, ["a&b", "sky"]);
            assert_eq!(read(&plain)?, None, "{name}");
            // New tags replace the old block instead of piling up.
            let second = facts("sun").write(&first)?;
            assert_eq!(second, facts("sun").write(&plain)?, "{name}");
            assert_eq!(read(&second)?.unwrap().tags, facts("sun").tags);
            if name == "a.gif" {
                assert!(second.starts_with(&plain[..plain.len() - 1]));
                std::fs::write(&path, second)?;
                assert_eq!(before, frames());
            }
            // Cut files fail cleanly.
            for n in 0..plain.len().min(400) {
                let _ = facts("sky").write(&plain[..n]);
            }
        }
        assert!(facts("sky").write(b"\x1aE\xdf\xa3 video").is_err());
        Ok(())
    }

    #[test]
    fn other_programs_keep_their_metadata() -> Result<()> {
        let f = facts("sky");
        let other = format!(
            "<x:xmpmeta><rdf:RDF><rdf:Description><dc:subject>mine</dc:subject></rdf:Description>{RDF_END}</x:xmpmeta>"
        );
        let merged = f.merge(Some(&other))?;
        assert!(merged.contains("<dc:subject>mine</dc:subject>"));
        assert!(merged.contains("<dragonstash:Program>DragonStash<"));
        assert_eq!(merged.matches("<dc:subject>").count(), 1);
        assert!(merged.contains("<rdf:li>artist:a&amp;b</rdf:li>"));
        assert_eq!(f.merge(Some(&merged))?, merged);
        assert!(f.merge(Some("something else")).is_err());
        Ok(())
    }
}
