//! Browsing e621, and the few changes a user can make there by clicking.
//! Nothing here runs on its own, and no request is repeated automatically.
use super::*;
use reqwest::Method;
use std::sync::Arc;

pub const PAGE: usize = 60;
static NEVER: AtomicBool = AtomicBool::new(false);
/// Pictures come from a separate file server, a few at a time. The open post
/// has its own places, so it never waits behind a page of previews.
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(6);
static FRONT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
pub const PICTURE: usize = 32 << 20;

struct Inner {
    session: ClientSession,
    key: String,
    /// Replaces the file server in tests.
    media: Option<Url>,
}
#[derive(Clone)]
pub struct Online(Arc<Inner>);

/// A post as shown while browsing.
#[derive(Clone, Debug)]
pub struct Listing {
    pub post: Post,
    pub preview: Option<String>,
    pub sample: Option<String>,
    pub size: (i64, i64),
    pub up: i64,
    pub down: i64,
    pub favorites: i64,
    pub favorited: bool,
    pub vote: i64,
    pub description: String,
    pub uploader: String,
    pub pools: Vec<i64>,
}
#[derive(Clone, Debug, Deserialize)]
pub struct Pool {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub post_ids: Vec<i64>,
}
impl Pool {
    pub fn title(&self) -> String {
        self.name.replace('_', " ")
    }
}
#[derive(Clone, Debug, Deserialize)]
pub struct Comment {
    pub id: i64,
    #[serde(default)]
    pub creator_name: Option<String>,
    pub created_at: String,
    pub body: String,
    #[serde(default)]
    pub score: i64,
    #[serde(default)]
    pub is_hidden: bool,
}

impl Post {
    pub fn id(&self) -> i64 {
        self.id
    }
    pub fn rating(&self) -> &str {
        &self.rating
    }
    pub fn tags(&self) -> &BTreeMap<String, Vec<String>> {
        &self.tags
    }
    pub fn url(&self) -> &str {
        &self.original.name
    }
    pub fn bytes(&self) -> u64 {
        self.original.size
    }
    pub fn available(&self) -> bool {
        !self.unavailable
    }
    pub fn date(&self) -> &str {
        self.created
            .as_deref()
            .and_then(|d| d.get(..10))
            .unwrap_or("")
    }
}
fn listing(r: Record) -> Option<Listing> {
    let post = r.post().ok()?;
    Some(Listing {
        post,
        preview: r.files.preview.and_then(|p| p.jpg),
        sample: r.files.sample.and_then(|p| p.jpg),
        size: (
            r.files.original.width.unwrap_or(0),
            r.files.original.height.unwrap_or(0),
        ),
        up: r.stats.score.up,
        down: r.stats.score.down,
        favorites: r.stats.fav_count,
        favorited: r.stats.is_favorited.unwrap_or(false),
        vote: r.stats.vote.unwrap_or(0),
        description: r.description.unwrap_or_default(),
        uploader: r.uploader_name.unwrap_or_default(),
        pools: r.pools,
    })
}

/// The account's own blacklist, which the site applies in the web page.
#[derive(Clone, Debug, Default)]
pub struct Blacklist(Vec<Vec<String>>);
impl Blacklist {
    pub fn parse(text: &str) -> Self {
        Self(
            text.to_lowercase()
                .lines()
                .map(|l| l.split('#').next().unwrap_or_default())
                .map(|l| l.split_whitespace().map(str::to_owned).collect())
                .filter(|l: &Vec<String>| !l.is_empty())
                .collect(),
        )
    }
    pub fn hides(&self, l: &Listing) -> bool {
        self.0.iter().any(|line| {
            let mut any = line.iter().filter_map(|t| t.strip_prefix('~')).peekable();
            let either = any.peek().is_none() || any.any(|t| matches(l, t));
            either
                && line
                    .iter()
                    .filter(|t| !t.starts_with('~'))
                    .all(|t| match t.strip_prefix('-') {
                        Some(t) => !matches(l, t),
                        None => matches(l, t),
                    })
        })
    }
}
fn matches(l: &Listing, term: &str) -> bool {
    let tagged = |t: &str| l.post.tags.values().flatten().any(|x| x == t);
    let Some((kind, value)) = term.split_once(':') else {
        return tagged(term);
    };
    let number = |n: i64| {
        for (sign, test) in [
            ("<=", i64::le as fn(&i64, &i64) -> bool),
            (">=", i64::ge),
            ("<", i64::lt),
            (">", i64::gt),
            ("", i64::eq),
        ] {
            if let Some(rest) = value.strip_prefix(sign) {
                return rest.parse().is_ok_and(|v| test(&n, &v));
            }
        }
        false
    };
    match kind {
        "rating" => value.starts_with(&l.post.rating),
        "id" => number(l.post.id),
        "score" => number(l.up + l.down),
        "favcount" => number(l.favorites),
        "user" | "uploader" => l.uploader.eq_ignore_ascii_case(value),
        "type" => l.post.original.name.ends_with(&format!(".{value}")),
        // Tags can contain colons themselves.
        _ => tagged(term),
    }
}

/// Comments and descriptions without the site's markup.
pub fn plain(text: &str) -> String {
    const MARKS: [&str; 13] = [
        "b", "i", "u", "s", "o", "sup", "sub", "spoiler", "quote", "code", "section", "color",
        "table",
    ];
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find('[') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let mark = rest.find(']').filter(|&end| {
            let name = rest[1..end].trim_start_matches('/');
            let name = name.split(['=', ',']).next().unwrap_or_default();
            MARKS.contains(&name.to_lowercase().as_str())
        });
        match mark {
            Some(end) => rest = &rest[end + 1..],
            None => {
                out.push('[');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out.trim().replace("\r\n", "\n")
}

impl Online {
    pub fn new(user: &str, key: &str) -> Result<Self> {
        ensure!(!key.is_empty(), "Enter the API key");
        Ok(Self(Arc::new(Inner {
            session: ClientSession::new(user)?,
            key: key.into(),
            media: None,
        })))
    }
    /// One request, never repeated, so a vote cannot be sent twice.
    async fn send(
        &self,
        method: Method,
        path: &[&str],
        query: &[(&str, &str)],
        form: &[(&str, &str)],
    ) -> Result<Vec<u8>> {
        let s = &self.0.session;
        let mut url = Url::parse(&s.api)?;
        url.path_segments_mut()
            .ok()
            .context("Invalid address")?
            .clear()
            .extend(path);
        throttle(&NEVER).await?;
        let mut request = s
            .client
            .request(method, url)
            .basic_auth(&s.user, Some(&self.0.key))
            .query(query);
        if !form.is_empty() {
            request = request.form(form);
        }
        let mut response = request
            .send()
            .await
            .map_err(|e| anyhow::Error::from(e.without_url()).context("e621 cannot be reached"))?;
        let status = response.status();
        let mut data = vec![];
        while let Some(part) = response.chunk().await? {
            ensure!(
                data.len() + part.len() <= 16 << 20,
                "The reply is too large"
            );
            data.extend_from_slice(&part);
        }
        if status.is_success() {
            return Ok(data);
        }
        let reason = serde_json::from_slice::<serde_json::Value>(&data)
            .ok()
            .and_then(|v| {
                let text = v.get("message").or_else(|| v.get("reason"))?;
                Some(text.as_str()?.to_owned())
            });
        match status.as_u16() {
            401 => bail!("e621 did not accept the username or API key"),
            403 => bail!(
                "e621 refused this. {}",
                reason.unwrap_or("Your account may not be allowed to do it.".into())
            ),
            404 => bail!("This no longer exists on e621"),
            429 | 503 => bail!("e621 is busy. Try again in a moment."),
            _ => bail!(
                "e621 returned an error. {}",
                reason.unwrap_or(status.to_string())
            ),
        }
    }
    async fn list<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Vec<T>> {
        let data = self.send(Method::GET, &[path], query, &[]).await?;
        // Some empty lists arrive as an object instead.
        if data.starts_with(b"{") {
            return Ok(vec![]);
        }
        serde_json::from_slice(&data).context("e621 sent a reply this version does not understand")
    }
    pub async fn posts(&self, tags: &str, page: u32) -> Result<Vec<Listing>> {
        let (page, limit) = (page.to_string(), PAGE.to_string());
        let query = [
            ("tags", tags),
            ("page", &page),
            ("limit", &limit),
            ("mode", "extended"),
        ];
        let rows: Vec<Record> = self.list("posts.json", &query).await?;
        Ok(rows.into_iter().filter_map(listing).collect())
    }
    /// Newest favorites first. A search cannot keep that order, so it goes
    /// through the normal post search.
    pub async fn favorites(&self, tags: &str, page: u32) -> Result<Vec<Listing>> {
        if !tags.is_empty() {
            let tags = format!("fav:{} {tags}", self.0.session.user);
            return self.posts(&tags, page).await;
        }
        let (page, limit) = (page.to_string(), PAGE.to_string());
        let query = [("page", &*page), ("limit", &limit), ("mode", "extended")];
        let rows: Vec<Record> = self.list("favorites.json", &query).await?;
        Ok(rows.into_iter().filter_map(listing).collect())
    }
    /// The given posts in the given order. Deleted ones are left out.
    pub async fn exact(&self, ids: &[i64]) -> Result<Vec<Listing>> {
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let names: Vec<_> = ids.iter().map(i64::to_string).collect();
        let mut rows = self.posts(&format!("id:{}", names.join(",")), 1).await?;
        rows.sort_by_key(|l| ids.iter().position(|id| *id == l.post.id));
        Ok(rows)
    }
    pub async fn pools(&self, name: &str, page: u32) -> Result<Vec<Pool>> {
        let page = page.to_string();
        let name = if name.is_empty() || name.contains('*') {
            name.to_owned()
        } else {
            format!("*{name}*")
        };
        let mut query = vec![("page", &*page), ("limit", "60")];
        if !name.is_empty() {
            query.push(("search[name_matches]", &name));
        }
        self.list("pools.json", &query).await
    }
    /// Pools of the posts found by a search, best placed first. e621 cannot
    /// sort pools by popularity itself. Posts come along as covers.
    pub async fn ranked_pools(
        &self,
        order: &str,
        page: u32,
        hide: &Blacklist,
    ) -> Result<(Vec<Listing>, Vec<Pool>)> {
        let rows = self.posts(&format!("inpool:true {order}"), page).await?;
        let mut ids: Vec<i64> = vec![];
        for l in rows.iter().filter(|l| l.post.available() && !hide.hides(l)) {
            for id in &l.pools {
                if !ids.contains(id) {
                    ids.push(*id);
                }
            }
        }
        let mut pools: Vec<Pool> = vec![];
        for part in ids.chunks(100) {
            let names: Vec<_> = part.iter().map(i64::to_string).collect();
            let (names, limit) = (names.join(","), part.len().to_string());
            let query = [("page", "1"), ("limit", &*limit), ("search[id]", &names)];
            pools.extend(self.list::<Pool>("pools.json", &query).await?);
        }
        pools.retain(|p| ids.contains(&p.id));
        pools.sort_by_key(|p| ids.iter().position(|id| *id == p.id));
        Ok((rows, pools))
    }
    pub async fn pool(&self, id: i64) -> Result<Pool> {
        let page = format!("{id}.json");
        let data = self.send(Method::GET, &["pools", &page], &[], &[]).await?;
        serde_json::from_slice(&data).context("e621 sent a reply this version does not understand")
    }
    pub async fn comments(&self, post: i64) -> Result<Vec<Comment>> {
        let post = post.to_string();
        let query = [
            ("group_by", "comment"),
            ("search[post_id]", &*post),
            ("limit", "100"),
        ];
        let mut rows: Vec<Comment> = self.list("comments.json", &query).await?;
        rows.retain(|c| !c.is_hidden);
        rows.sort_by_key(|c| c.id);
        Ok(rows)
    }
    pub async fn blacklist(&self) -> Result<Blacklist> {
        #[derive(Deserialize)]
        struct Own {
            #[serde(default)]
            blacklisted_tags: Option<String>,
        }
        let page = format!("{}.json", self.0.session.user);
        let data = self.send(Method::GET, &["users", &page], &[], &[]).await?;
        let own: Own = serde_json::from_slice(&data)?;
        Ok(Blacklist::parse(&own.blacklisted_tags.context(
            "e621 did not include the blacklist of this account",
        )?))
    }
    /// Set the vote to 1 or -1, or remove it with 0.
    pub async fn vote(&self, post: i64, score: i64) -> Result<()> {
        let (id, text) = (post.to_string(), score.to_string());
        let path = ["posts", &id, "votes.json"];
        if score == 0 {
            self.send(Method::DELETE, &path, &[], &[]).await?;
        } else {
            let form = [("score", &*text), ("no_unvote", "true")];
            self.send(Method::POST, &path, &[], &form).await?;
        }
        Ok(())
    }
    pub async fn favorite(&self, post: i64, on: bool) -> Result<()> {
        let id = post.to_string();
        if on {
            self.send(Method::POST, &["favorites.json"], &[], &[("post_id", &id)])
                .await?;
        } else {
            let page = format!("{id}.json");
            self.send(Method::DELETE, &["favorites", &page], &[], &[])
                .await?;
        }
        Ok(())
    }
    pub async fn comment(&self, post: i64, body: &str) -> Result<()> {
        let id = post.to_string();
        let form = [("comment[post_id]", &*id), ("comment[body]", body)];
        self.send(Method::POST, &["comments.json"], &[], &form)
            .await?;
        Ok(())
    }
    /// A picture or video from the file server. Carries no credentials.
    pub async fn media(&self, url: &str, limit: usize, front: bool) -> Result<Vec<u8>> {
        let mut url = check_url(url)?;
        if let Some(host) = &self.0.media {
            let path = url.path().to_owned();
            url = host.clone();
            url.set_path(&path);
        }
        let _slot = if front { &FRONT } else { &SLOTS }.acquire().await?;
        let response = self
            .0
            .session
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| e.without_url())?;
        read(response, limit).await
    }
    /// A picture, from `store` if it was fetched before. Addresses contain the
    /// checksum of the file, so a stored copy never gets old.
    pub async fn picture(&self, url: &str, front: bool, store: Option<PathBuf>) -> Result<Vec<u8>> {
        use sha2::{Digest, Sha256};
        let place = store.map(|dir| {
            let file = dir.join(format!("{:x}", Sha256::digest(url)));
            (dir, file)
        });
        if let Some((_, file)) = &place
            && let Ok(data) = fs::read(file)
        {
            if let Ok(f) = File::options().append(true).open(file) {
                let _ = f.set_modified(SystemTime::now());
            }
            return Ok(data);
        }
        let data = self.media(url, PICTURE, front).await?;
        if let Some((dir, file)) = place {
            // Only a convenience, so a full disk must not hide the picture.
            let _ = keep(&dir, &file, &data);
        }
        Ok(data)
    }
}
fn keep(dir: &Path, file: &Path, data: &[u8]) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(dir)?;
    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(data)?;
    tmp.persist(file)?;
    Ok(())
}
/// Remove the pictures that were not used for the longest time.
pub fn trim(dir: &Path, limit: u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<_> = entries
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok().filter(|m| m.is_file())?;
            Some((meta.modified().ok()?, meta.len(), e.path()))
        })
        .collect();
    files.sort_unstable();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    for (_, size, path) in files {
        if total <= limit {
            break;
        }
        if fs::remove_file(path).is_ok() {
            total -= size;
        }
    }
}

impl Library {
    /// Download these posts, ahead of everything already waiting. The flag
    /// says whether the post is a favorite on e621.
    pub async fn request(
        &self,
        account: &str,
        posts: &[(Post, bool)],
        o: &Options,
    ) -> Result<usize> {
        self.writable()?;
        let front = self.front().await?;
        let mut tx = self.db.begin().await?;
        let run: Option<i64> = sqlx::query_scalar("SELECT max(id) FROM sync_runs WHERE account=?")
            .bind(account)
            .fetch_one(&mut *tx)
            .await?;
        let run = match run {
            Some(run) => run,
            // Favorites always refer to a run. This one stays out of History.
            None => sqlx::query("INSERT INTO sync_runs(account,status) VALUES(?,'browser')")
                .bind(account)
                .execute(&mut *tx)
                .await?
                .last_insert_rowid(),
        };
        let mut queued = 0;
        for (post, favorite) in posts.iter().filter(|p| !p.0.unavailable) {
            sqlx::query(
                "INSERT INTO favorites(account,post_id,record,last_seen,active,wanted) VALUES(?,?,?,?,?,1)
                 ON CONFLICT(account,post_id) DO UPDATE SET
                 record=excluded.record,wanted=1,active=max(active,excluded.active)",
            )
            .bind(account)
            .bind(post.id)
            .bind(serde_json::to_string(post)?)
            .bind(run)
            .bind(favorite)
            .execute(&mut *tx)
            .await?;
            let (variant, asset) = post.asset(o.sample);
            let old: Option<(i64, String, String)> = sqlx::query_as(
                "SELECT id,status,filename FROM transfers WHERE account=? AND post_id=? AND variant=? AND digest=?",
            )
            .bind(account)
            .bind(post.id)
            .bind(variant)
            .bind(&asset.checksum)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some((id, status, name)) = old {
                if status == "done" && self.root.join(&name).try_exists()? {
                    continue;
                }
                sqlx::query(
                    "UPDATE transfers SET status='queued',hidden=0,detail='',priority=? WHERE id=?",
                )
                .bind(front)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            } else {
                sqlx::query("INSERT INTO transfers(account,post_id,variant,filename,size,digest,priority) VALUES(?,?,?,?,?,?,?)")
                    .bind(account)
                    .bind(post.id)
                    .bind(variant)
                    .bind(post.filename(o)?)
                    .bind(asset.size as i64)
                    .bind(&asset.checksum)
                    .bind(front)
                    .execute(&mut *tx)
                    .await?;
            }
            queued += 1;
        }
        tx.commit().await?;
        Ok(queued)
    }
    /// Follow a change made on e621. New favorites arrive with the next sync.
    pub async fn mark_favorite(&self, account: &str, post: i64, on: bool) -> Result<()> {
        self.writable()?;
        sqlx::query("UPDATE favorites SET active=? WHERE account=? AND post_id=?")
            .bind(on)
            .bind(account)
            .bind(post)
            .execute(&self.db)
            .await?;
        Ok(())
    }
    pub async fn save_pool(&self, id: i64, name: &str, posts: &[i64]) -> Result<()> {
        self.writable()?;
        let mut tx = self.db.begin().await?;
        sqlx::query("INSERT INTO pools(id,name) VALUES(?,?) ON CONFLICT(id) DO UPDATE SET name=excluded.name")
            .bind(id)
            .bind(name)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM pool_posts WHERE pool_id=?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        for (position, post) in posts.iter().enumerate() {
            sqlx::query("INSERT INTO pool_posts(pool_id,position,post_id) VALUES(?,?,?)")
                .bind(id)
                .bind(position as i64)
                .bind(post)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }
    pub async fn remove_pool(&self, id: i64) -> Result<()> {
        self.writable()?;
        sqlx::query("DELETE FROM pools WHERE id=?")
            .bind(id)
            .execute(&self.db)
            .await?;
        Ok(())
    }
    /// Saved pools with their posts in reading order.
    pub async fn pools(&self) -> Result<Vec<Pool>> {
        // An older index opened read-only has no such table.
        let known: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM sqlite_master WHERE name='pool_posts'")
                .fetch_optional(&self.db)
                .await?;
        if known.is_none() {
            return Ok(vec![]);
        }
        let rows: Vec<(i64, String, i64)> = sqlx::query_as(
            "SELECT id,name,post_id FROM pools JOIN pool_posts ON pool_id=id ORDER BY name,id,position",
        )
        .fetch_all(&self.db)
        .await?;
        let mut pools: Vec<Pool> = vec![];
        for (id, name, post) in rows {
            if pools.last().is_none_or(|p| p.id != id) {
                pools.push(Pool {
                    id,
                    name,
                    category: String::new(),
                    post_ids: vec![],
                });
            }
            pools.last_mut().unwrap().post_ids.push(post);
        }
        Ok(pools)
    }
}

/// A small stand-in for e621. Returns its client and a log of requests.
#[cfg(test)]
pub fn mock(movie: Vec<u8>) -> (Online, Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(std::sync::Mutex::new(vec![]));
    let seen = log.clone();
    let post = |id: i64, tags: &str| {
        format!(
            r#"{{"id":{id},"created_at":"2026-04-18T10:00:00.000-04:00","uploader_name":"poster","description":"[b]Hello[/b]","pools":[7],
            "files":{{"meta":{{"md5":"{id:032}","size":900}},"original":{{"width":90,"height":60,"url":"https://static1.e621.net/data/{id}.png"}},
            "preview":{{"jpg":"https://static1.e621.net/data/preview/{id}.jpg"}},"sample":{{"jpg":"https://static1.e621.net/data/sample/{id}.jpg"}}}},
            "stats":{{"score":{{"up":5,"down":-1,"total":4}},"fav_count":3,"is_favorited":false,"vote":0,"comment_count":1}},
            "rating":"s","tags":{{"artist":["someone"],"general":[{tags}]}}}}"#
        )
    };
    let image =
        gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 90, 60).unwrap();
    image.fill(0x3a6ea5ff);
    let png = image.save_to_bufferv("png", &[]).unwrap();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                continue;
            }
            let (mut size, mut signed) = (0, false);
            loop {
                let mut head = String::new();
                if reader.read_line(&mut head).unwrap_or(0) == 0 || head == "\r\n" {
                    break;
                }
                let head = head.to_lowercase();
                signed |= head.starts_with("authorization:");
                if let Some(n) = head.strip_prefix("content-length:") {
                    size = n.trim().parse().unwrap();
                }
            }
            let mut form = vec![0; size];
            reader.read_exact(&mut form).unwrap();
            let line = line.trim_end_matches(" HTTP/1.1\r\n").to_owned();
            // Only the file server is asked without credentials.
            assert_eq!(signed, !line.contains(" /data/"), "{line}");
            let first = line.contains("page=1&");
            let body = if line.contains(" /data/4.webm") {
                movie.clone()
            } else if line.contains(" /data/") {
                png.clone()
            } else if line.starts_with("GET /posts.json") && first && line.contains("14d") {
                format!("[{}]", post(4, r#""movie""#).replace("4.png", "4.webm")).into()
            } else if line.starts_with("GET /posts.json") && line.contains("id%3A") {
                format!("[{},{}]", post(1, r#""sky""#), post(2, r#""sea""#)).into()
            } else if line.starts_with("GET /posts.json") && first && line.contains("inpool") {
                let in_pools = |id, tags, pools: &str| post(id, tags).replace("[7]", pools);
                format!(
                    "[{},{},{}]",
                    in_pools(3, r#""spider""#, "[9]"),
                    in_pools(1, r#""sky""#, "[10,7]"),
                    in_pools(2, r#""sea""#, "[7]")
                )
                .into()
            } else if line.starts_with("GET /posts.json") && first {
                let hidden = post(3, r#""spider""#);
                format!("[{},{},{hidden}]", post(1, r#""sky""#), post(2, r#""sea""#)).into()
            } else if line.starts_with("GET /favorites.json") && first {
                format!("[{}]", post(2, r#""sea""#)).into()
            } else if line.starts_with("GET /users/fixture.json") {
                br#"{"id":3,"blacklisted_tags":"spider -cute # no\n"}"#.to_vec()
            } else if line.starts_with("GET /comments.json") {
                br#"[{"id":5,"creator_name":"friend","created_at":"2026-04-19T10:00:00","body":"[quote]Nice[/quote] one","score":2}]"#.to_vec()
            } else if line.starts_with("GET /pools.json") && first {
                br#"[
                    {"id":7,"name":"Moon_Comic","category":"series","post_ids":[2,1]},
                    {"id":8,"name":"A_long_pool_name_that_wraps_across_multiple_lines","category":"collection","post_ids":[3,1]},
                    {"id":9,"name":"Hidden_cover","category":"series","post_ids":[3]},
                    {"id":10,"name":"Night_sky","category":"collection","post_ids":[1,2]}
                ]"#.to_vec()
            } else if line.starts_with("GET /pools/7.json") {
                br#"{"id":7,"name":"Moon_Comic","category":"series","post_ids":[2,1]}"#.to_vec()
            } else if line.starts_with("GET ") {
                b"[]".to_vec()
            } else {
                b"{}".to_vec()
            };
            let form = String::from_utf8(form).unwrap();
            seen.lock()
                .unwrap()
                .push(format!("{line} {form}").trim().to_owned());
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(&body);
        }
    });
    let mut session = ClientSession::new("fixture").unwrap();
    session.api = format!("{base}/favorites.json");
    let online = Online(Arc::new(Inner {
        session,
        key: "fixture".into(),
        media: Some(Url::parse(&base).unwrap()),
    }));
    (online, log)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn browsing_and_actions_use_the_documented_requests() -> Result<()> {
        let (c, log) = mock(vec![]);
        let rows = c.posts("sky order:score", 1).await?;
        assert_eq!(rows.len(), 3);
        assert_eq!((rows[0].up, rows[0].down, rows[0].size), (5, -1, (90, 60)));
        let hide = c.blacklist().await?;
        let shown: Vec<_> = rows.iter().map(|l| !hide.hides(l)).collect();
        assert_eq!(shown, [true, true, false]);
        // A pool keeps its own order.
        let ids: Vec<_> = c.exact(&[2, 1]).await?.iter().map(|l| l.post.id).collect();
        assert_eq!(ids, [2, 1]);
        // Pools follow their best post. Blacklisted posts do not count.
        let (_, pools) = c.ranked_pools("order:hot", 1, &hide).await?;
        assert_eq!(pools.iter().map(|p| p.id).collect::<Vec<_>>(), [10, 7]);
        let (rows, pools) = c.ranked_pools("order:hot", 2, &hide).await?;
        assert!(rows.is_empty() && pools.is_empty());
        assert_eq!(plain(&c.comments(1).await?[0].body), "Nice one");
        assert!(
            c.media("https://static1.e621.net/data/1.png", 9999, true)
                .await?
                .len()
                > 20
        );
        assert!(
            c.media("https://elsewhere.example/data/1.png", 9999, true)
                .await
                .is_err()
        );
        let dir = tempfile::tempdir()?;
        let store = || Some(dir.path().join("online"));
        log.lock().unwrap().clear();
        let url = "https://static1.e621.net/data/preview/1.jpg";
        let first = c.picture(url, false, store()).await?;
        assert_eq!(c.picture(url, false, store()).await?, first);
        assert_eq!(log.lock().unwrap().len(), 1);
        let left = || fs::read_dir(dir.path().join("online")).unwrap().count();
        trim(&store().unwrap(), first.len() as u64);
        assert_eq!(left(), 1);
        trim(&store().unwrap(), 0);
        assert_eq!(left(), 0);
        log.lock().unwrap().clear();
        c.vote(1, -1).await?;
        c.vote(1, 0).await?;
        c.favorite(1, true).await?;
        c.favorite(1, false).await?;
        c.comment(1, "Hi & bye").await?;
        assert_eq!(
            *log.lock().unwrap(),
            [
                "POST /posts/1/votes.json score=-1&no_unvote=true",
                "DELETE /posts/1/votes.json",
                "POST /favorites.json post_id=1",
                "DELETE /favorites/1.json",
                "POST /comments.json comment%5Bpost_id%5D=1&comment%5Bbody%5D=Hi+%26+bye",
            ]
        );
        Ok(())
    }

    #[test]
    fn blacklist_lines() {
        let mut l = Listing {
            post: Post {
                id: 10,
                rating: "e".into(),
                tags: BTreeMap::from([("general".into(), vec!["dog".into(), "sky".into()])]),
                original: Asset {
                    name: "a.webm".into(),
                    size: 1,
                    checksum: String::new(),
                },
                sample: None,
                score: None,
                created: None,
                unavailable: false,
            },
            preview: None,
            sample: None,
            size: (1, 1),
            up: 1,
            down: -8,
            favorites: 0,
            favorited: false,
            vote: 0,
            description: String::new(),
            uploader: "Someone".into(),
            pools: vec![],
        };
        for (line, hidden) in [
            ("Dog sky", true),
            ("dog -sky", false),
            ("~cat ~dog", true),
            ("~cat ~fox", false),
            ("rating:explicit", true),
            ("rating:s dog", false),
            ("score:<-5", true),
            ("score:>=0", false),
            ("type:webm", true),
            ("user:someone", true),
            ("# dog", false),
            ("dog # comment", true),
        ] {
            assert_eq!(Blacklist::parse(line).hides(&l), hidden, "{line}");
        }
        l.post.tags.clear();
        assert!(!Blacklist::parse("dog").hides(&l));
        assert_eq!(plain("[b]Hi[/b] [x] [section=a b]c[/section]"), "Hi [x] c");
    }
}
