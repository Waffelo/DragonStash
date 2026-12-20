//! HTTP for syncing, which only reads. API credentials are only applied to the fixed API endpoint.
//! The caller owns a dedicated worker and a current-thread Tokio runtime.
use super::*;
use reqwest::{Client, StatusCode, Url, header};
use std::time::{Duration, Instant, SystemTime};

#[path = "remote.rs"]
pub mod remote;

static NEXT: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

pub struct ClientSession {
    client: Client,
    user: String,
    api: String,
}

/// One entry of the bare list returned with `mode=extended`, the only mode
/// that groups tags by category.
#[derive(Deserialize)]
struct Record {
    id: i64,
    rating: String,
    tags: BTreeMap<String, Vec<String>>,
    files: Files,
    stats: Stats,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    uploader_name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    pools: Vec<i64>,
}
#[derive(Deserialize)]
struct Files {
    meta: Meta,
    original: Original,
    #[serde(default)]
    preview: Option<Picture>,
    #[serde(default)]
    sample: Option<Picture>,
}
#[derive(Deserialize)]
struct Picture {
    #[serde(default)]
    jpg: Option<String>,
}
#[derive(Deserialize)]
struct Meta {
    md5: Option<String>,
    size: Option<u64>,
}
#[derive(Deserialize)]
struct Original {
    url: Option<String>,
    #[serde(default)]
    width: Option<i64>,
    #[serde(default)]
    height: Option<i64>,
}
#[derive(Deserialize)]
struct Stats {
    score: Score,
    #[serde(default)]
    fav_count: i64,
    #[serde(default)]
    is_favorited: Option<bool>,
    #[serde(default)]
    vote: Option<i64>,
}
#[derive(Deserialize)]
struct Score {
    total: i64,
    #[serde(default)]
    up: i64,
    #[serde(default)]
    down: i64,
}
impl Record {
    fn post(&self) -> Result<Post> {
        let url = self.files.original.url.clone().unwrap_or_default();
        let digest = self.files.meta.md5.clone().unwrap_or_default();
        let size = self.files.meta.size.unwrap_or_default();
        // Deleted posts have no file. Flash and other formats the app
        // cannot open are recorded without stopping the scan.
        let unavailable = url.is_empty() || digest.is_empty() || size == 0 || !supported(&url);
        if !unavailable {
            check_url(&url)?;
            ensure!(
                digest.len() == 32 && digest.bytes().all(|c| c.is_ascii_hexdigit()),
                "Invalid checksum"
            );
            ensure!((1..=8_589_934_592).contains(&size), "Unsupported file size");
        }
        Ok(Post {
            id: self.id,
            rating: self.rating.clone(),
            tags: self.tags.clone(),
            original: Asset {
                name: url,
                size,
                checksum: digest,
            },
            sample: None,
            score: Some(self.stats.score.total),
            created: self.created_at.clone(),
            unavailable,
        })
    }
}

#[derive(Deserialize)]
struct Profile {
    name: String,
    #[serde(default)]
    avatar_id: Option<i64>,
    #[serde(default)]
    favorite_count: Option<usize>,
}
#[derive(Deserialize)]
struct Thumbnail {
    #[serde(default)]
    preview_url: Option<String>,
    #[serde(default)]
    file_url: Option<String>,
    #[serde(default)]
    file_ext: String,
    #[serde(default)]
    size: usize,
}
const AVATAR_LIMIT: usize = 16 << 20;
impl Thumbnail {
    /// Previews are still images, so a GIF needs its original file.
    fn picture(self) -> Option<String> {
        if self.file_ext == "gif" && self.size <= AVATAR_LIMIT && self.file_url.is_some() {
            self.file_url
        } else {
            self.preview_url
        }
    }
}

async fn read(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    ensure!(
        response.status() == StatusCode::OK,
        "Unexpected provider response"
    );
    let mut data = Vec::new();
    while let Some(bytes) = response.chunk().await? {
        ensure!(
            data.len() + bytes.len() <= limit,
            "Provider reply exceeds limit"
        );
        data.extend_from_slice(&bytes);
    }
    Ok(data)
}

fn delay(value: Option<&header::HeaderValue>) -> Option<Duration> {
    let s = value?.to_str().ok()?;
    if let Ok(seconds) = s.parse() {
        return Some(Duration::from_secs(seconds));
    }
    Some(
        httpdate::parse_http_date(s)
            .ok()?
            .duration_since(SystemTime::now())
            .unwrap_or_default(),
    )
}
async fn wait(duration: Duration, stop: &AtomicBool) -> Result<()> {
    let start = Instant::now();
    loop {
        ensure!(!stop.load(Ordering::Relaxed), "Paused");
        let left = duration.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Ok(());
        }
        tokio::time::sleep(left.min(Duration::from_millis(100))).await;
    }
}
async fn throttle(stop: &AtomicBool) -> Result<()> {
    loop {
        let sleep = {
            let mut next = NEXT.lock().unwrap();
            let now = Instant::now();
            let left = next.unwrap_or(now).saturating_duration_since(now);
            if left.is_zero() {
                *next = Some(now + Duration::from_secs(1));
                return Ok(());
            }
            left
        };
        wait(sleep, stop).await?;
    }
}
fn check_url(s: &str) -> Result<Url> {
    let url = Url::parse(s)?;
    ensure!(
        url.scheme() == "https"
            && url.host_str() == Some("static1.e621.net")
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path().starts_with("/data/"),
        "Unexpected media origin"
    );
    Ok(url)
}
impl ClientSession {
    fn new(user: &str) -> Result<Self> {
        ensure!(
            !user.is_empty()
                && user.len() <= 80
                && user.bytes().all(|c| c.is_ascii_graphic() && c != b':'),
            "Enter your e621 username"
        );
        let client = Client::builder()
            .user_agent(format!(
                "DragonStash/{} (by {} on e621)",
                env!("CARGO_PKG_VERSION"),
                user
            ))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            client,
            user: user.into(),
            api: "https://e621.net/favorites.json".into(),
        })
    }
    async fn get(
        &self,
        build: impl Fn() -> reqwest::RequestBuilder,
        stop: &AtomicBool,
    ) -> Result<reqwest::Response> {
        for attempt in 0..=3 {
            ensure!(!stop.load(Ordering::Relaxed), "Paused");
            throttle(stop).await?;
            match build().send().await {
                Ok(response) => {
                    let status = response.status();
                    if matches!(
                        status,
                        StatusCode::OK
                            | StatusCode::PARTIAL_CONTENT
                            | StatusCode::RANGE_NOT_SATISFIABLE
                    ) {
                        return Ok(response);
                    }
                    if matches!(status.as_u16(), 401 | 403) {
                        bail!("Authentication or access denied. Check the username and API key.");
                    }
                    ensure!(
                        matches!(status.as_u16(), 429 | 502 | 503 | 504),
                        "Provider returned {status}"
                    );
                    let pause = delay(response.headers().get(header::RETRY_AFTER))
                        .unwrap_or(Duration::from_secs(2 << attempt));
                    if let Some(at) = Instant::now().checked_add(pause) {
                        let mut next = NEXT.lock().unwrap();
                        *next = Some(next.unwrap_or(at).max(at));
                    }
                    ensure!(
                        pause <= Duration::from_secs(90),
                        "Provider requested a long wait. Retry later."
                    );
                    if attempt < 3 {
                        wait(pause, stop).await?;
                    }
                }
                Err(e) if attempt == 3 => return Err(e.without_url().into()),
                Err(_) => wait(Duration::from_secs(2 << attempt), stop).await?,
            }
        }
        bail!("Provider busy. Retry later.")
    }
    async fn json<T: serde::de::DeserializeOwned>(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
        key: &str,
        stop: &AtomicBool,
    ) -> Result<T> {
        let mut url = Url::parse(&self.api)?;
        url.path_segments_mut()
            .ok()
            .context("Invalid address")?
            .clear()
            .extend(path);
        let request = || {
            self.client
                .get(url.clone())
                .basic_auth(&self.user, Some(key))
                .query(query)
        };
        let data = read(self.get(request, stop).await?, 1 << 20).await?;
        Ok(serde_json::from_slice(&data)?)
    }
    async fn profile(&self, key: &str, stop: &AtomicBool) -> Result<Profile> {
        let page = format!("{}.json", self.user);
        let p: Profile = self.json(&["users", &page], &[], key, stop).await?;
        // An all-digit name could be looked up as another user's ID.
        ensure!(
            p.name.eq_ignore_ascii_case(&self.user),
            "Unexpected profile"
        );
        Ok(p)
    }
    async fn avatar_url(&self, post: i64, key: &str, stop: &AtomicBool) -> Result<Option<String>> {
        let page = format!("{post}.json");
        let t: Thumbnail = self
            .json(&["posts", &page], &[("mode", "thumbnail")], key, stop)
            .await?;
        Ok(t.picture())
    }
    /// Keep one small picture per account, fetched again only when it changes.
    async fn save_avatar(
        &self,
        (dir, prefix): (&Path, &str),
        post: Option<i64>,
        key: &str,
        stop: &AtomicBool,
    ) -> Result<()> {
        let name = post.map(|id| format!("{prefix}-{id}-v2"));
        if let Some(name) = &name
            && !dir.join(name).exists()
            && let Some(url) = self.avatar_url(post.unwrap_or(0), key, stop).await?
        {
            let url = check_url(&url)?;
            let data = read(
                self.get(|| self.client.get(url.clone()), stop).await?,
                AVATAR_LIMIT,
            )
            .await?;
            fs::create_dir_all(dir)?;
            let mut tmp = NamedTempFile::new_in(dir)?;
            tmp.write_all(&data)?;
            tmp.persist(dir.join(name))?;
        }
        for entry in fs::read_dir(dir)?.flatten() {
            let file = entry.file_name().to_string_lossy().into_owned();
            if file.starts_with(prefix) && Some(&file) != name.as_ref() {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }
    async fn favorites(
        &self,
        key: &str,
        known: Option<&HashSet<i64>>,
        stop: &AtomicBool,
        report: &impl Fn(usize),
    ) -> Result<Vec<Post>> {
        ensure!(!key.is_empty(), "Enter the API key");
        let mut posts = Vec::new();
        let mut seen = HashSet::new();
        for page in 1..=100 {
            let response = self
                .get(
                    || {
                        self.client
                            .get(&self.api)
                            .basic_auth(&self.user, Some(key))
                            .query(&[("page", page), ("limit", 100)])
                            .query(&[("mode", "extended")])
                    },
                    stop,
                )
                .await?;
            let data = read(response, 16 << 20).await?;
            let records = serde_json::from_slice::<Vec<Record>>(&data)
                .context("e621 sent a reply this version does not understand")?;
            if records.is_empty() {
                return Ok(posts);
            }
            let familiar = known.is_some_and(|known| records.iter().all(|r| known.contains(&r.id)));
            for r in records {
                ensure!(
                    r.id > 0 && seen.insert(r.id),
                    "Favorites changed during pagination. Retry the full scan."
                );
                posts.push(r.post()?);
            }
            report(posts.len());
            if familiar {
                return Ok(posts);
            }
        }
        bail!("Bulk threshold reached. No removals applied. Use provider exports.")
    }
    pub(super) async fn save(
        &self,
        a: &Asset,
        out: &mut File,
        stop: &AtomicBool,
        progress: &impl Fn(u64),
    ) -> Result<()> {
        self.fetch(check_url(&a.name)?, a, out, stop, progress)
            .await
    }
    /// Continue a partial file only when the server confirms the exact range.
    async fn fetch(
        &self,
        url: Url,
        a: &Asset,
        out: &mut File,
        stop: &AtomicBool,
        progress: &impl Fn(u64),
    ) -> Result<()> {
        use md5::{Digest, Md5};
        let mut hash = Md5::new();
        out.rewind()?;
        let mut n = std::io::copy(out, &mut hash)?;
        if n == a.size && format!("{:x}", hash.clone().finalize()) == a.checksum {
            return Ok(());
        }
        let reset = |out: &mut File| -> Result<()> {
            out.set_len(0)?;
            Ok(out.rewind()?)
        };
        if n >= a.size {
            reset(out)?;
            (n, hash) = (0, Md5::new());
        }
        let mut response = self
            .get(
                || {
                    let request = self.client.get(url.clone());
                    if n > 0 {
                        request.header(header::RANGE, format!("bytes={n}-"))
                    } else {
                        request
                    }
                },
                stop,
            )
            .await?;
        if response.status() == StatusCode::OK {
            // Full content, either as asked or because ranges are unsupported.
            reset(out)?;
            (n, hash) = (0, Md5::new());
        } else {
            let range = format!("bytes {n}-{}/{}", a.size - 1, a.size);
            let sent = response
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok());
            if n == 0
                || response.status() != StatusCode::PARTIAL_CONTENT
                || sent != Some(range.as_str())
            {
                reset(out)?;
                bail!("The server could not resume this file. Retry to start over.");
            }
        }
        if let Some(size) = response.content_length() {
            ensure!(size == a.size - n, "Remote size changed. Scan again.");
        }
        while let Some(data) = response.chunk().await? {
            ensure!(!stop.load(Ordering::Relaxed), "Paused");
            n += data.len() as u64;
            ensure!(n <= a.size, "Unexpected response length");
            hash.update(&data);
            out.write_all(&data)?;
            progress(n);
        }
        ensure!(n == a.size, "The download ended early. Retry to continue.");
        if format!("{:x}", hash.finalize()) != a.checksum {
            reset(out)?;
            bail!("Size or checksum mismatch");
        }
        Ok(())
    }
}

impl Provider {
    /// Without a key only queued media transfers are possible. `known` limits
    /// the scan to pages that contain new favorites.
    pub async fn connect(
        user: &str,
        key: Option<&str>,
        known: Option<&HashSet<i64>>,
        stop: &AtomicBool,
        avatars: (&Path, &str),
        report: &impl Fn(usize, Option<usize>),
    ) -> Result<Self> {
        let client = ClientSession::new(user)?;
        let posts = match key {
            Some(key) => {
                // Decoration and a total for the progress bar. The scan itself
                // reports any real connection problem.
                let mut total = None;
                if let Ok(p) = client.profile(key, stop).await {
                    let _ = client.save_avatar(avatars, p.avatar_id, key, stop).await;
                    total = p.favorite_count.filter(|_| known.is_none());
                }
                let report = |n| report(n, total);
                report(0);
                client.favorites(key, known, stop, &report).await?
            }
            None => vec![],
        };
        Ok(Self {
            root: PathBuf::new(),
            data: Manifest {
                account: format!("e621:{}", user.to_lowercase()),
                posts,
            },
            session: Some(client),
            quick: known.is_some(),
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn server(responses: Vec<(&'static str, &'static str)>) -> Result<ClientSession> {
        use std::{
            io::{BufRead, BufReader},
            net::TcpListener,
        };
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let mut c = ClientSession::new("fixture")?;
        c.api = format!("http://{}/favorites.json", listener.local_addr()?);
        std::thread::spawn(move || {
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(
                    line.starts_with("GET /users/fixture.json ")
                        || line.starts_with("GET /posts/7.json?mode=thumbnail ")
                        || (line.starts_with("GET /favorites.json?page=")
                            && line.contains("&mode=extended ")),
                    "{line}"
                );
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                }
                write!(stream,"HTTP/1.1 {status}\r\nRetry-After: 0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        Ok(c)
    }
    #[tokio::test]
    async fn retries_rate_limit_then_pages_and_rejects_bad_auth() -> Result<()> {
        let stop = AtomicBool::new(false);
        let c = server(vec![
            ("429 Too Many Requests", ""),
            (
                "200 OK",
                r#"[{"id":1,"created_at":"2026-04-18T10:00:00.000-04:00","files":{"meta":{"md5":"00000000000000000000000000000000","ext":"png","size":1000,"duration":null,"has_sample":false},"original":{"width":9,"height":9,"url":"https://static1.e621.net/data/a.png"}},"stats":{"score":{"up":3,"down":-1,"total":2},"fav_count":1},"rating":"s","tags":{"artist":["a"],"contributor":["b"]}}]"#,
            ),
            ("200 OK", r#"[]"#),
        ])?;
        assert_eq!(c.favorites("fixture", None, &stop, &|_| {}).await?.len(), 1);
        let c = server(vec![("401 Unauthorized", "")])?;
        assert!(
            c.favorites("fixture", None, &stop, &|_| {})
                .await
                .unwrap_err()
                .to_string()
                .contains("Authentication")
        );
        assert!(check_url("https://example.com/data/a.png").is_err());
        Ok(())
    }
    #[tokio::test]
    async fn quick_scan_stops_at_known_posts_and_keeps_deleted_ones() -> Result<()> {
        let stop = AtomicBool::new(false);
        let c = server(vec![
            (
                "200 OK",
                r#"[{"id":9,"created_at":"2026-04-18T10:00:00.000-04:00","files":{"meta":{"md5":"00000000000000000000000000000000","ext":"png","size":10,"duration":null,"has_sample":false},"original":{"width":9,"height":9,"url":null}},"stats":{"score":{"up":3,"down":-1,"total":2},"fav_count":1},"rating":"e","tags":{}}]"#,
            ),
            (
                "200 OK",
                r#"[{"id":4,"created_at":"2026-04-18T10:00:00.000-04:00","files":{"meta":{"md5":"00000000000000000000000000000000","ext":"png","size":1000,"duration":null,"has_sample":false},"original":{"width":9,"height":9,"url":"https://static1.e621.net/data/a.png"}},"stats":{"score":{"up":3,"down":-1,"total":2},"fav_count":1},"rating":"s","tags":{}}]"#,
            ),
        ])?;
        let flash = server(vec![
            (
                "200 OK",
                r#"[{"id":5,"created_at":"2026-04-18T10:00:00.000-04:00","files":{"meta":{"md5":"00000000000000000000000000000000","ext":"png","size":10,"duration":null,"has_sample":false},"original":{"width":9,"height":9,"url":"https://static1.e621.net/data/a.swf"}},"stats":{"score":{"up":3,"down":-1,"total":0},"fav_count":1},"rating":"s","tags":{}}]"#,
            ),
            ("200 OK", "[]"),
        ])?;
        assert!(flash.favorites("fixture", None, &stop, &|_| {}).await?[0].unavailable);
        let posts = c
            .favorites("fixture", Some(&HashSet::from([4])), &stop, &|_| {})
            .await?;
        assert_eq!(posts.len(), 2);
        assert!(posts[0].unavailable && !posts[1].unavailable);
        assert_eq!(posts[0].score, Some(2));
        Ok(())
    }
    #[tokio::test]
    async fn interrupted_download_resumes_only_with_a_matching_range() -> Result<()> {
        use md5::{Digest, Md5};
        use std::io::{BufRead, BufReader};
        let body: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        let asset = Asset {
            name: String::new(),
            size: body.len() as u64,
            checksum: format!("{:x}", Md5::digest(&body)),
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let url = Url::parse(&format!("http://{}/data/a.png", listener.local_addr()?))?;
        let content = body.clone();
        // Cut off, resumed, wrong range, then a server without range support.
        let server = std::thread::spawn(move || {
            let mut seen = vec![];
            for step in 0..4 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut range = String::new();
                for line in BufReader::new(&stream).lines() {
                    let line = line.unwrap().to_lowercase();
                    if let Some(r) = line.strip_prefix("range: ") {
                        range = r.to_owned();
                    }
                    if line.is_empty() {
                        break;
                    }
                }
                seen.push(range);
                let (head, data) = match step {
                    0 => ("200 OK\r\nContent-Length: 5000", &content[..2000]),
                    1 => (
                        "206 Partial Content\r\nContent-Range: bytes 2000-4999/5000\r\nContent-Length: 3000",
                        &content[2000..],
                    ),
                    2 => (
                        "206 Partial Content\r\nContent-Range: bytes 0-4999/5000\r\nContent-Length: 5000",
                        &content[..],
                    ),
                    _ => ("200 OK\r\nContent-Length: 5000", &content[..]),
                };
                write!(stream, "HTTP/1.1 {head}\r\nConnection: close\r\n\r\n").unwrap();
                let _ = stream.write_all(data);
            }
            seen
        });
        let c = ClientSession::new("fixture")?;
        let stop = AtomicBool::new(false);
        let read = |f: &mut File| -> Result<Vec<u8>> {
            let mut v = vec![];
            f.rewind()?;
            f.read_to_end(&mut v)?;
            Ok(v)
        };
        let mut file = tempfile::tempfile()?;
        assert!(
            c.fetch(url.clone(), &asset, &mut file, &stop, &|_| {})
                .await
                .is_err()
        );
        assert_eq!(read(&mut file)?, &body[..2000]);
        c.fetch(url.clone(), &asset, &mut file, &stop, &|_| {})
            .await?;
        assert_eq!(read(&mut file)?, body);
        // Already complete, so no request is made.
        c.fetch(url.clone(), &asset, &mut file, &stop, &|_| {})
            .await?;
        file.set_len(10)?;
        assert!(
            c.fetch(url.clone(), &asset, &mut file, &stop, &|_| {})
                .await
                .is_err()
        );
        assert_eq!(file.metadata()?.len(), 0);
        file.rewind()?;
        file.write_all(b"damaged")?;
        c.fetch(url, &asset, &mut file, &stop, &|_| {}).await?;
        assert_eq!(read(&mut file)?, body);
        assert_eq!(
            server.join().unwrap(),
            ["", "bytes=2000-", "bytes=10-", "bytes=7-"]
        );
        Ok(())
    }

    #[tokio::test]
    async fn profile_gives_total_and_a_checked_avatar() -> Result<()> {
        let stop = AtomicBool::new(false);
        let c = server(vec![
            (
                "200 OK",
                r#"{"id":3,"name":"Fixture","avatar_id":7,"favorite_count":250}"#,
            ),
            (
                "200 OK",
                r#"{"id":7,"file_ext":"gif","size":900,"file_url":"https://elsewhere.example/data/a.gif","preview_url":"https://static1.e621.net/data/a.jpg"}"#,
            ),
        ])?;
        let p = c.profile("fixture", &stop).await?;
        assert_eq!((p.avatar_id, p.favorite_count), (Some(7), Some(250)));
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("me-5-v2"), b"old")?;
        let save = |id| c.save_avatar((dir.path(), "me"), id, "fixture", &stop);
        // A foreign address is refused and the old picture stays.
        assert!(save(Some(7)).await.is_err());
        assert!(dir.path().join("me-5-v2").exists());
        save(Some(5)).await?;
        save(None).await?;
        assert!(!dir.path().join("me-5-v2").exists());
        let picture = |ext: &str, size| {
            let (file_url, preview_url) = (Some("file".into()), Some("still".into()));
            Thumbnail {
                preview_url,
                file_url,
                file_ext: ext.into(),
                size,
            }
            .picture()
        };
        assert_eq!(picture("gif", 900).as_deref(), Some("file"));
        assert_eq!(picture("gif", AVATAR_LIMIT + 1).as_deref(), Some("still"));
        assert_eq!(picture("png", 900).as_deref(), Some("still"));
        Ok(())
    }
}
