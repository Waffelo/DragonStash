//! Account settings and the sync clock. API keys never reach the database.
use super::{Library, sync::Options};
use anyhow::{Result, ensure};
use std::path::PathBuf;

/// Full scans are the only ones allowed to infer removals.
const FULL_EVERY: i64 = 7 * 86400;
const RETRY: i64 = 3600;

#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    /// Matches `favorites.account` and `sync_runs.account`.
    pub name: String,
    pub remote: bool,
    /// Username or offline provider folder.
    pub source: String,
    pub automatic: bool,
    pub on_launch: bool,
    pub interval: i64,
    pub options: Options,
    pub last_attempt: i64,
    pub last_success: i64,
    pub last_full: i64,
}

impl Account {
    pub fn next(&self) -> Option<i64> {
        self.automatic.then(|| {
            let wait = if self.last_success >= self.last_attempt {
                self.interval
            } else {
                self.interval.min(RETRY)
            };
            self.last_attempt + wait
        })
    }
    pub fn due(&self, now: i64, launch: bool) -> bool {
        // A clock that moved backwards must not postpone syncing for years.
        let skewed = self.last_attempt > now;
        (launch && self.on_launch && (skewed || now - self.last_attempt >= 60))
            || self.next().is_some_and(|at| skewed || now >= at)
    }
    pub fn needs_full(&self, now: i64) -> bool {
        self.last_full == 0 || self.last_full > now || now - self.last_full >= FULL_EVERY
    }
}

type Row = (
    String,
    String,
    String,
    bool,
    bool,
    i64,
    String,
    i64,
    i64,
    i64,
);

impl Library {
    pub async fn accounts(&self) -> Result<Vec<Account>> {
        if !self.organized {
            return Ok(vec![]);
        }
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT account,kind,source,automatic,on_launch,interval,options,last_attempt,last_success,last_full
             FROM accounts ORDER BY account",
        )
        .fetch_all(&self.db)
        .await?;
        rows.into_iter()
            .map(|r| {
                Ok(Account {
                    name: r.0,
                    remote: r.1 == "e621",
                    source: r.2,
                    automatic: r.3,
                    on_launch: r.4,
                    interval: r.5,
                    options: serde_json::from_str(&r.6)?,
                    last_attempt: r.7,
                    last_success: r.8,
                    last_full: r.9,
                })
            })
            .collect()
    }

    /// Adds or updates settings. Sync times survive, except that new filters
    /// require a full scan because a quick one skips known posts.
    pub async fn save_account(&self, a: &Account) -> Result<()> {
        self.writable()?;
        ensure!(
            !a.name.is_empty() && a.name.starts_with("e621:") == a.remote,
            "Invalid account"
        );
        sqlx::query(
            "INSERT INTO accounts(account,kind,source,automatic,on_launch,interval,options) VALUES(?,?,?,?,?,?,?)
             ON CONFLICT(account) DO UPDATE SET source=excluded.source,automatic=excluded.automatic,
             on_launch=excluded.on_launch,interval=excluded.interval,
             last_full=CASE WHEN options=excluded.options THEN last_full ELSE 0 END,options=excluded.options",
        )
        .bind(&a.name)
        .bind(if a.remote { "e621" } else { "fixture" })
        .bind(&a.source)
        .bind(a.automatic)
        .bind(a.on_launch)
        .bind(a.interval.max(900))
        .bind(serde_json::to_string(&a.options)?)
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Favorites, queue history and media remain browsable.
    pub async fn remove_account(&self, name: &str) -> Result<()> {
        self.writable()?;
        if let Some(path) = self.avatar(name) {
            let _ = std::fs::remove_file(path);
        }
        sqlx::query("DELETE FROM accounts WHERE account=?")
            .bind(name)
            .execute(&self.db)
            .await?;
        Ok(())
    }

    fn avatar_prefix(name: &str) -> String {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(name))[..16].to_owned()
    }
    pub fn avatar_slot(&self, name: &str) -> (PathBuf, String) {
        (
            self.file.with_file_name("avatars"),
            Self::avatar_prefix(name),
        )
    }
    pub fn avatar(&self, name: &str) -> Option<PathBuf> {
        let (dir, prefix) = self.avatar_slot(name);
        std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .find(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            .map(|e| e.path())
    }

    /// Returns false if another window claimed the same slot first.
    pub async fn claim(&self, a: &Account, now: i64) -> Result<bool> {
        self.writable()?;
        Ok(
            sqlx::query("UPDATE accounts SET last_attempt=? WHERE account=? AND last_attempt=?")
                .bind(now)
                .bind(&a.name)
                .bind(a.last_attempt)
                .execute(&self.db)
                .await?
                .rows_affected()
                == 1,
        )
    }

    pub async fn synced(&self, name: &str, now: i64, full: bool) -> Result<()> {
        sqlx::query(
            "UPDATE accounts SET last_success=?,last_full=CASE WHEN ? THEN ? ELSE last_full END WHERE account=?",
        )
        .bind(now)
        .bind(full)
        .bind(now)
        .bind(name)
        .execute(&self.db)
        .await?;
        Ok(())
    }
}

pub mod secrets {
    //! Blocking Secret Service calls for worker threads.
    use anyhow::{Context, Result};
    use gtk::gio::Cancellable;
    use libsecret::{COLLECTION_DEFAULT, Schema, SchemaAttributeType, SchemaFlags};
    use std::collections::HashMap;

    fn schema() -> Schema {
        Schema::new(
            "io.github.dragonstash.DragonStash",
            SchemaFlags::NONE,
            HashMap::from([("account", SchemaAttributeType::String)]),
        )
    }
    pub fn store(account: &str, key: &str) -> Result<()> {
        libsecret::password_store_sync(
            Some(&schema()),
            HashMap::from([("account", account)]),
            Some(COLLECTION_DEFAULT),
            "DragonStash API key",
            key,
            Cancellable::NONE,
        )
        .context("The system keyring did not save the API key")
    }
    pub fn load(account: &str) -> Result<String> {
        libsecret::password_lookup_sync(
            Some(&schema()),
            HashMap::from([("account", account)]),
            Cancellable::NONE,
        )
        .context("The system keyring is unavailable")?
        .map(Into::into)
        .context("No API key saved. Open Manage account to enter it.")
    }
    pub fn clear(account: &str) -> Result<()> {
        libsecret::password_clear_sync(
            Some(&schema()),
            HashMap::from([("account", account)]),
            Cancellable::NONE,
        )
        .context("The system keyring did not remove the API key")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn account() -> Account {
        Account {
            name: "test".into(),
            remote: false,
            source: "/fixtures".into(),
            automatic: true,
            on_launch: false,
            interval: 86400,
            options: Options::default(),
            last_attempt: 0,
            last_success: 0,
            last_full: 0,
        }
    }

    #[test]
    fn clock_handles_launch_failure_and_skew() {
        let mut a = account();
        let now = 1_000_000;
        assert!(a.due(now, false));
        a.last_attempt = now;
        a.last_success = now;
        assert!(!a.due(now + 86399, false));
        assert!(a.due(now + 86400, false));
        a.last_success = 0;
        assert!(!a.due(now + 3599, false));
        assert!(a.due(now + 3600, false));
        assert!(a.due(now - 5, false));
        a.automatic = false;
        assert!(!a.due(now * 2, true));
        a.on_launch = true;
        assert!(a.due(now + 60, true));
        assert!(!a.due(now + 5, true));
        assert!(!a.due(now * 2, false));
        assert_eq!(a.next(), None);
        assert!(a.needs_full(now));
        a.last_full = now;
        assert!(!a.needs_full(now + 60));
        assert!(a.needs_full(now + FULL_EVERY));
    }

    #[tokio::test]
    async fn accounts_persist_and_only_one_window_claims() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = super::super::open(dir.path()).await?;
        let mut a = account();
        db.save_account(&a).await?;
        assert!(db.claim(&a, 50).await?);
        assert!(!db.claim(&a, 51).await?);
        db.synced("test", 60, true).await?;
        a.interval = 3600;
        db.save_account(&a).await?;
        let saved = &db.accounts().await?[0];
        assert_eq!(
            (saved.last_attempt, saved.last_full, saved.interval),
            (50, 60, 3600)
        );
        a.options.rating = "s".into();
        db.save_account(&a).await?;
        assert_eq!(db.accounts().await?[0].last_full, 0);
        db.remove_account("test").await?;
        assert!(db.accounts().await?.is_empty());
        Ok(())
    }
}
