//! Read-only HTTP. API credentials are only applied to the fixed API endpoint.
//! The caller owns a dedicated worker and a current-thread Tokio runtime.
use super::*;
use reqwest::{Client, StatusCode, Url, header};
use std::time::{Duration, Instant, SystemTime};

static NEXT: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

pub struct ClientSession {
    client: Client,
    user: String,
    api: String,
}

#[derive(Deserialize)]
struct Page {
    posts: Vec<Record>,
}
#[derive(Deserialize)]
struct Record {
    id: i64,
    rating: String,
    tags: BTreeMap<String, Vec<String>>,
    file: RemoteFile,
}
#[derive(Deserialize)]
struct RemoteFile {
    md5: Option<String>,
    size: Option<u64>,
    url: Option<String>,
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
                    if status == StatusCode::OK {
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
    async fn favorites(&self, key: &str, stop: &AtomicBool) -> Result<Vec<Post>> {
        ensure!(!key.is_empty(), "Enter the API key");
        let mut posts = Vec::new();
        let mut seen = HashSet::new();
        for page in 1..=100 {
            let mut response = self
                .get(
                    || {
                        self.client
                            .get(&self.api)
                            .basic_auth(&self.user, Some(key))
                            .query(&[("page", page), ("limit", 100)])
                    },
                    stop,
                )
                .await?;
            let mut data = Vec::new();
            while let Some(bytes) = response.chunk().await? {
                ensure!(
                    data.len() + bytes.len() <= 16 * 1024 * 1024,
                    "Provider page exceeds limit"
                );
                data.extend_from_slice(&bytes);
            }
            let records = serde_json::from_slice::<Page>(&data)?.posts;
            if records.is_empty() {
                return Ok(posts);
            }
            for r in records {
                ensure!(
                    r.id > 0 && seen.insert(r.id),
                    "Favorites changed during pagination. Retry the full scan."
                );
                let file = r.file;
                let url = file.url.context(
                    "Some files are unavailable. Scan incomplete, previous favorites retained.",
                )?;
                check_url(&url)?;
                let digest = file.md5.context("No original checksum")?;
                ensure!(
                    digest.len() == 32 && digest.bytes().all(|c| c.is_ascii_hexdigit()),
                    "Invalid checksum"
                );
                let size = file.size.context("Missing original size")?;
                ensure!((1..=8_589_934_592).contains(&size), "Unsupported file size");
                posts.push(Post {
                    id: r.id,
                    rating: r.rating,
                    tags: r.tags,
                    original: Asset {
                        name: url,
                        size,
                        checksum: digest,
                    },
                    sample: None,
                });
            }
        }
        bail!("Bulk threshold reached. No removals applied. Use provider exports.")
    }
    pub(super) async fn save(
        &self,
        a: &Asset,
        out: &mut File,
        stop: &AtomicBool,
        progress: &impl Fn(String),
    ) -> Result<()> {
        use md5::{Digest, Md5};
        let url = check_url(&a.name)?;
        let mut response = self.get(|| self.client.get(url.clone()), stop).await?;
        if let Some(size) = response.content_length() {
            ensure!(size == a.size, "Remote size changed. Scan again.");
        }
        let mut hash = Md5::new();
        let mut n = 0;
        let start = Instant::now();
        while let Some(data) = response.chunk().await? {
            ensure!(!stop.load(Ordering::Relaxed), "Paused");
            n += data.len() as u64;
            ensure!(n <= a.size, "Unexpected response length");
            hash.update(&data);
            out.write_all(&data)?;
            progress(format!(
                "{}%   {:.1} MiB/s",
                n * 100 / a.size,
                n as f64 / start.elapsed().as_secs_f64().max(0.001) / 1048576.
            ));
        }
        ensure!(
            n == a.size && format!("{:x}", hash.finalize()) == a.checksum,
            "Size or checksum mismatch"
        );
        Ok(())
    }
}

impl Provider {
    pub async fn connect(user: &str, key: &str, scan: bool, stop: &AtomicBool) -> Result<Self> {
        let client = ClientSession::new(user)?;
        let posts = if scan {
            client.favorites(key, stop).await?
        } else {
            vec![]
        };
        Ok(Self {
            root: PathBuf::new(),
            data: Manifest {
                account: format!("e621:{}", user.to_lowercase()),
                posts,
            },
            session: Some(client),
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
                assert!(line.starts_with("GET /favorites.json?page="));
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
                r#"{"posts":[{"id":1,"rating":"s","tags":{},"file":{"url":"https://static1.e621.net/data/a.png","size":1000,"md5":"00000000000000000000000000000000"}}]}"#,
            ),
            ("200 OK", r#"{"posts":[]}"#),
        ])?;
        assert_eq!(c.favorites("fixture", &stop).await?.len(), 1);
        let c = server(vec![("401 Unauthorized", "")])?;
        assert!(
            c.favorites("fixture", &stop)
                .await
                .unwrap_err()
                .to_string()
                .contains("Authentication")
        );
        assert!(check_url("https://example.com/data/a.png").is_err());
        Ok(())
    }
}
