use std::{fs, io::ErrorKind, path::Path};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{Client, Error, Item, Result, VERSION, menu};

// The durable catalog can grow without making session memory proportional
// to it. Bound the raw SQLite response bodies separately from decoded art.
const SESSION_BYTES: usize = 32 * 1024 * 1024;
const SESSION_PAGES: usize = 512;
const LIST_REUSE_SECONDS: u64 = 30;

/// A show, season or stream list and any failure to update it.
#[derive(Debug)]
pub struct Listing<T> {
    /// Rows from the last successful response.
    pub rows: Vec<T>,
    /// A temporary failure left the previous rows in use.
    pub warning: Option<Error>,
    /// Age of the response in seconds, independent of subsequent reads.
    pub age_seconds: u64,
}

impl<T> Listing<T> {
    pub(super) fn current(rows: Vec<T>) -> Self {
        Self { rows, warning: None, age_seconds: 0 }
    }
}

pub(super) fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| Error::Profile),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(Error::Profile),
    }
}

pub(super) struct Database(pub(super) Connection);

struct Response {
    expires: u64,
    prepared: Option<u64>,
    bytes: Vec<u8>,
}

pub(super) struct CachedPage {
    bytes: Vec<u8>,
    pub(super) stale: bool,
}

impl CachedPage {
    pub(super) fn decode(self) -> Result<Value> {
        serde_json::from_slice(&self.bytes).map_err(|_| Error::Profile)
    }
}

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Error::Profile
    }
}

impl Database {
    pub(super) fn open(dir: &Path) -> Result<Self> {
        let path = dir.join("stream-cinema.sqlite");
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .mode(0o600)
                .open(&path)
                .map_err(|_| Error::Profile)?;
        }
        let db = Connection::open(path)?;
        db.execute_batch(
            "
            PRAGMA secure_delete = ON;
            PRAGMA temp_store = MEMORY;
            CREATE TABLE IF NOT EXISTS profile (
                name TEXT PRIMARY KEY, value BLOB NOT NULL
            );
            CREATE TABLE IF NOT EXISTS watching (
                owner BLOB NOT NULL, series INTEGER NOT NULL,
                title_key TEXT NOT NULL, entry BLOB NOT NULL,
                UNIQUE(owner, series, title_key)
            );
            CREATE TABLE IF NOT EXISTS seen (
                owner BLOB NOT NULL, path TEXT NOT NULL,
                PRIMARY KEY(owner, path)
            );
            CREATE TABLE IF NOT EXISTS pages (
                key BLOB PRIMARY KEY, expires INTEGER NOT NULL,
                prepared INTEGER, response BLOB NOT NULL
            );
            CREATE TABLE IF NOT EXISTS new_movies (
                movie BLOB PRIMARY KEY, poster BLOB, fanart BLOB
            );
            CREATE TABLE IF NOT EXISTS shelf_pages (
                slot INTEGER PRIMARY KEY, scope BLOB NOT NULL, page BLOB NOT NULL
            );
            CREATE TABLE IF NOT EXISTS shelf_members (
                slot INTEGER NOT NULL, item BLOB NOT NULL, art BLOB,
                PRIMARY KEY(slot,item)
            );
            CREATE TABLE IF NOT EXISTS shelf_posters (
                slot INTEGER NOT NULL, poster BLOB NOT NULL,
                PRIMARY KEY(slot,poster)
            );
            CREATE TABLE IF NOT EXISTS artwork (
                key BLOB PRIMARY KEY, data BLOB, retry INTEGER NOT NULL DEFAULT 0
            );
            CREATE TEMP TABLE session_art (
                key BLOB PRIMARY KEY, data BLOB, retry INTEGER NOT NULL DEFAULT 0
            );
            CREATE TEMP TABLE later_pages (
                key BLOB PRIMARY KEY, expires INTEGER NOT NULL,
                prepared INTEGER, response BLOB NOT NULL
            );",
        )?;
        let db = Self(db);
        db.remove_legacy_streams()?;
        Ok(db)
    }

    // Account-wide checkpoints have no reliable viewer attribution.
    pub(super) fn start_profile_history(&self) -> Result<()> {
        if self.load::<bool>("profile_history")? != Some(true) {
            let tx = self.0.unchecked_transaction()?;
            tx.execute("DELETE FROM watching", [])?;
            self.save("profile_history", &true)?;
            tx.commit()?;
        }
        Ok(())
    }

    fn remove_legacy_streams(&self) -> Result<()> {
        if self.load::<bool>("streams_pruned")? == Some(true) {
            return Ok(());
        }
        let tx = self.0.unchecked_transaction()?;
        // Older versions stored lists and versioned identifiers beside
        // menus. Keep all menu responses, even empty or expired shelves.
        tx.execute(
            "DELETE FROM pages WHERE prepared IS NULL
             AND key NOT IN (SELECT page FROM shelf_pages)
             AND CASE WHEN json_valid(CAST(response AS TEXT)) THEN
               json_type(CAST(response AS TEXT), '$.menu') IS NULL
               AND (json_type(CAST(response AS TEXT), '$.strms') IS NOT NULL
                 OR json_type(CAST(response AS TEXT), '$.version') IS NOT NULL)
             END",
            [],
        )?;
        self.save("streams_pruned", &true)?;
        Ok(tx.commit()?)
    }

    pub(super) fn save(
        &self,
        name: &str,
        value: &impl Serialize,
    ) -> Result<()> {
        let data = serde_json::to_vec(value).map_err(|_| Error::Profile)?;
        self.0.execute(
            "INSERT OR REPLACE INTO profile VALUES (?, ?)",
            params![name, data],
        )?;
        Ok(())
    }

    pub(super) fn load<T: DeserializeOwned>(
        &self,
        name: &str,
    ) -> Result<Option<T>> {
        let data: Option<Vec<u8>> = self
            .0
            .query_row(
                "SELECT value FROM profile WHERE name = ?",
                [name],
                |r| r.get(0),
            )
            .optional()?;
        data.map(|v| serde_json::from_slice(&v).map_err(|_| Error::Profile))
            .transpose()
    }

    pub(super) fn page(
        &self,
        key: &[u8],
        now: u64,
        later: bool,
    ) -> Result<Option<Value>> {
        self.snapshot(key, now, later)?
            .filter(|page| !page.stale)
            .map(CachedPage::decode)
            .transpose()
    }

    fn response(&self, key: &[u8], later: bool) -> Result<Option<Response>> {
        let table = if later { "later_pages" } else { "pages" };
        Ok(self
            .0
            .query_row(
                &format!("SELECT expires, prepared, response FROM {table} WHERE key = ?"),
                [key],
                |r| {
                    Ok(Response {
                        expires: r.get(0)?,
                        prepared: r.get(1)?,
                        bytes: r.get(2)?,
                    })
                },
            )
            .optional()?)
    }

    // One raw response with two independent lifetimes. Rebuilding the
    // prepared menu from SimpleCache must never slide the API expiry.
    // Retain expired bytes for shelves that display before revalidation.
    pub(super) fn snapshot(
        &self,
        key: &[u8],
        now: u64,
        later: bool,
    ) -> Result<Option<CachedPage>> {
        let Some(Response { expires, prepared, bytes }) =
            self.response(key, later)?
        else {
            return Ok(None);
        };
        if !prepared.is_some_and(|t| t <= now && now - t <= 300) {
            if !(1..=86400).contains(&expires.saturating_sub(now)) {
                return Ok(Some(CachedPage { bytes, stale: true }));
            }
            if prepared.is_some() {
                let table = if later { "later_pages" } else { "pages" };
                self.0.execute(
                    &format!("UPDATE {table} SET prepared = ? WHERE key = ?"),
                    params![now, key],
                )?;
            }
        }
        Ok(Some(CachedPage { bytes, stale: false }))
    }

    pub(super) fn store(
        &self,
        key: &[u8],
        now: u64,
        data: &Value,
        visible: bool,
        later: bool,
    ) -> Result<()> {
        let table = if later { "later_pages" } else { "pages" };
        let expires = now.saturating_add(ttl(data)).min(i64::MAX as u64);
        let prepared = visible.then_some(now);
        let bytes = serde_json::to_vec(data).map_err(|_| Error::Response)?;
        self.0.execute(
            &format!("INSERT OR REPLACE INTO {table} VALUES (?, ?, ?, ?)"),
            params![key, expires, prepared, bytes],
        )?;
        self.0.execute(
            &format!(
                "DELETE FROM {table} WHERE expires <= ?1 AND
            (prepared IS NULL OR prepared < ?1 - 300)
            AND key NOT IN (SELECT page FROM shelf_pages)"
            ),
            [now],
        )?;
        if later {
            // SQLite can read a BLOB's length without reading its contents.
            // Keep the most recently inserted responses with unchanged TTLs.
            self.0.execute(
                "DELETE FROM later_pages WHERE rowid IN (
                    SELECT rowid FROM (
                        SELECT rowid, sum(length(response)) OVER newest AS bytes,
                               row_number() OVER newest AS position
                        FROM later_pages WINDOW newest AS (ORDER BY rowid DESC)
                    ) WHERE bytes > ?1 OR position > ?2
                )",
                params![SESSION_BYTES, SESSION_PAGES],
            )?;
        }
        Ok(())
    }
}

fn ttl(response: &Value) -> u64 {
    match &response["system"]["TTL"] {
        Value::Null => 3600,
        v => v.as_u64().or_else(|| v.as_str()?.parse().ok()).unwrap_or(0),
    }
}

impl Client {
    pub(super) fn browse(&mut self, path: &str) -> Result<Vec<Item>> {
        let response = self.fetch_page(path, true, false)?;
        self.catalog.ingest(&response, self)?;
        menu::parse(&response, self)
    }

    pub(super) fn page_key(&self, url: &str) -> Vec<u8> {
        let key = format!("{VERSION}|{}|{url}", self.state.account_key);
        ring::digest::digest(&ring::digest::SHA256, key.as_bytes())
            .as_ref()
            .to_vec()
    }

    // The prepared menu timestamp can move when a shelf is rebuilt. Recover
    // the original fetch time from the fixed expiry and the stored API TTL.
    pub(super) fn listing<T>(
        &mut self,
        path: &str,
        directory: bool,
        later: bool,
        refresh: bool,
        parse: impl Fn(&Client, &Value) -> Result<Vec<T>>,
    ) -> Result<Listing<T>> {
        if let Some(data) = self.static_menu.get(path).filter(|v| !v.is_null())
        {
            return parse(self, data).map(Listing::current);
        }
        if !self.configured() {
            return Err(Error::Credentials);
        }
        let url = self.prepare(path, &[])?;
        let key = self.page_key(&url);
        let now = self.transport.now();
        let cached = self.db.response(&key, later)?.and_then(
            |Response { expires, bytes, .. }| {
                let data: Value = serde_json::from_slice(&bytes).ok()?;
                let fetched = expires.checked_sub(ttl(&data))?;
                let age = now.checked_sub(fetched)?;
                Some((data, age, expires))
            },
        );
        if !refresh
            && let Some((data, age, expires)) = &cached
            && *age < LIST_REUSE_SECONDS
            && (1..=86400).contains(&expires.saturating_sub(now))
        {
            return Ok(Listing {
                rows: parse(self, data)?,
                warning: None,
                age_seconds: *age,
            });
        }
        let result = self.request_api(&url, directory).and_then(|data| {
            let rows = parse(self, &data)?;
            self.store_page(&key, &data, directory, later)?;
            Ok(Listing::current(rows))
        });
        match (result, cached) {
            // A successful stream response can withdraw the last original.
            // A manual refresh must invalidate the previous choices too.
            (Err(Error::NoStream), _) if !directory => {
                self.db.0.execute(
                    "DELETE FROM later_pages WHERE key = ?",
                    [&key],
                )?;
                Err(Error::NoStream)
            }
            (
                Err(
                    error @ (Error::Network
                    | Error::Wait(_)
                    | Error::Response
                    | Error::Status(429 | 500..=599)),
                ),
                Some((data, age_seconds, _)),
            ) => Ok(Listing {
                rows: parse(self, &data)?,
                warning: Some(error),
                age_seconds,
            }),
            (other, _) => other,
        }
    }

    // Ordinary directories have a prepared 300-second window. Search
    // responses use the API lifetime in temporary memory only.
    pub(super) fn fetch_page(
        &mut self,
        path: &str,
        directory: bool,
        later: bool,
    ) -> Result<Value> {
        if let Some(data) = self.static_menu.get(path).filter(|v| !v.is_null())
        {
            return Ok(data.clone());
        }
        if !self.configured() {
            return Err(Error::Credentials);
        }
        let url = self.prepare(path, &[])?;
        let hash = self.page_key(&url);
        if let Some(page) = self.db.page(&hash, self.transport.now(), later)? {
            return Ok(page);
        }
        let response = self.request_api(&url, directory)?;
        self.store_page(&hash, &response, directory, later)?;
        Ok(response)
    }

    fn store_page(
        &self,
        hash: &[u8],
        response: &Value,
        directory: bool,
        later: bool,
    ) -> Result<()> {
        // Neither cache should hold a signed file link or an identifier,
        // even if the server returned one in place of a stream list.
        if !directory
            && (response.get("version").is_some()
                || [
                    &response["url"],
                    &response["link"],
                    &response["data"]["link"],
                ]
                .iter()
                .any(|v| {
                    v.as_str().is_some_and(|s| {
                        s.starts_with("https://") || s.starts_with("http://")
                    })
                }))
        {
            return Ok(());
        }
        let prepared = directory && menu::has_items(response, self)?;
        self.db.store(hash, self.transport.now(), response, prepared, later)
    }
}
