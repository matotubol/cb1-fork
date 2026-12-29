//! Shared artwork. Shelf membership controls background prefetch only.
//! Compressed files survive ranking changes until explicitly cleared.
use std::io::Cursor;

use image::{ImageFormat, ImageReader, Limits, RgbImage};
use ring::digest::{SHA256, digest};
use rusqlite::{OptionalExtension, params};
use serde_json::Value;
use ureq::http::Request;
use url::Url;

use crate::{Client, Error, Item, Result, menu, posters::MAX_BYTES};

const MAX_TITLES: usize = 100;
pub(super) const HOST: &str = "img.stream-cinema.online";

/// Stable first-page slots in the private SQLite profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i64)]
pub enum Shelf {
    /// Latest movies, including the original single-shelf cache.
    NewMovies = 0,
    /// Popular movies.
    PopularMovies = 1,
    /// Trending movies.
    TrendingMovies = 2,
    /// Latest series.
    NewSeries = 3,
    /// Popular series.
    PopularSeries = 4,
    /// Trending series.
    TrendingSeries = 5,
}

/// Opaque identity for decoded images. Row positions change on refresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ArtworkKey([u8; 32]);

/// Artwork variants shown in the carousel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Artwork {
    /// Portrait cover in the horizontal row.
    Poster,
    /// Wide backdrop for the selected movie.
    Fanart,
}

pub(super) fn link(value: &Value) -> Option<String> {
    let url = Url::parse(value.as_str()?).ok()?;
    (url.scheme() == "https"
        && url.host_str() == Some(HOST)
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none())
    .then(|| url.into())
}

impl ArtworkKey {
    pub(super) fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub(super) fn bytes(self) -> [u8; 32] {
        self.0
    }

    pub(super) fn hex(self) -> String {
        const HEX: &[u8] = b"0123456789abcdef";
        let mut name = String::with_capacity(64);
        for b in self.0 {
            name.push(HEX[usize::from(b >> 4)] as char);
            name.push(HEX[usize::from(b & 15)] as char);
        }
        name
    }
}

impl Item {
    /// Identity of the preferred image, shared across shelves.
    pub fn artwork_key(&self) -> Option<ArtworkKey> {
        self.artwork_key_for(self.artwork()?)
    }

    /// Keep a portrait and a wide image independent in the decoded cache.
    pub fn artwork_key_for(&self, kind: Artwork) -> Option<ArtworkKey> {
        let Some(url) = kind.url(self) else {
            return match kind {
                Artwork::Poster => self.cached_poster_key,
                Artwork::Fanart => None,
            };
        };
        Some(ArtworkKey(
            digest(&SHA256, url.as_bytes())
                .as_ref()
                .try_into()
                .expect("SHA-256 has 32 bytes"),
        ))
    }

    /// One cover per title, independent of the shape of the selected card.
    pub fn artwork(&self) -> Option<Artwork> {
        (self.poster.is_some() || self.cached_poster_key.is_some())
            .then_some(Artwork::Poster)
    }
}

impl Artwork {
    fn url(self, item: &Item) -> Option<&str> {
        match self {
            Self::Poster => item.poster.as_deref(),
            Self::Fanart => item.fanart.as_deref(),
        }
    }

    fn decode(self, bytes: &[u8]) -> Result<RgbImage> {
        if bytes.len() > MAX_BYTES {
            return Err(Error::Response);
        }
        let format =
            image::guess_format(bytes).map_err(|_| Error::Response)?;
        if !matches!(
            format,
            ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP
        ) {
            return Err(Error::Response);
        }
        let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
        let mut limits = Limits::default();
        limits.max_image_width = Some(4096);
        limits.max_image_height = Some(4096);
        limits.max_alloc = Some(64 * 1024 * 1024);
        reader.limits(limits);
        let image = reader.decode().map_err(|_| Error::Response)?;
        let (w, h) = match self {
            // The focused cover occupies about 800 physical lines at 4K.
            Self::Poster => (560, 800),
            Self::Fanart => (1600, 900),
        };
        Ok(if image.width() > w || image.height() > h {
            image.thumbnail(w, h).into_rgb8()
        } else {
            image.into_rgb8()
        })
    }
}

impl Client {
    /// Open the original Movies → New shelf.
    pub fn enter_new(&mut self, folder: &Item) -> Result<Vec<Item>> {
        self.enter_shelf(Shelf::NewMovies, folder)
    }

    fn shelf_scope(&self) -> Result<Vec<u8>> {
        // The root request includes language, filters, skin and device.
        // page_key additionally scopes the snapshot to this account.
        Ok(self.page_key(&self.prepare("/", &[])?))
    }

    // Older builds stored wide images as the primary reference and
    // posters separately. Relink the saved lists before removing any
    // images. This leaves API deadlines and other profiles alone.
    pub(super) fn migrate_covers(&self) -> Result<()> {
        let scope = self.shelf_scope()?;
        if self.db.load::<Vec<u8>>("cover_scope")?.as_ref() == Some(&scope)
            && !self.db.0.query_row(
                "SELECT EXISTS(SELECT 1 FROM shelf_posters)
                 OR EXISTS(SELECT 1 FROM artwork WHERE data IS NOT NULL)",
                [],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Ok(());
        }
        let tx = self.db.0.unchecked_transaction()?;
        {
            let mut query = tx.prepare(
                "SELECT slot,response FROM shelf_pages JOIN pages ON page=key WHERE scope=?")?;
            let mut update = tx.prepare(
                "UPDATE shelf_members SET art=? WHERE slot=? AND item=?",
            )?;
            let mut rows = query.query([&scope])?;
            while let Some(row) = rows.next()? {
                let slot: i64 = row.get(0)?;
                let bytes: Vec<u8> = row.get(1)?;
                let data: Value = serde_json::from_slice(&bytes)
                    .map_err(|_| Error::Profile)?;
                for item in
                    menu::parse(&data, self)?.iter().filter(|i| !i.is_next())
                {
                    if let Some(path) = &item.path {
                        let id = self.page_key(&self.prepare(path, &[])?);
                        update.execute(params![
                            item.artwork_key().map(|k| k.0),
                            slot,
                            id
                        ])?;
                    }
                }
                tx.execute("DELETE FROM shelf_posters WHERE slot=?", [slot])?;
            }
        }
        tx.execute_batch(
            "INSERT OR IGNORE INTO artwork(key)
            SELECT art FROM shelf_members WHERE art IS NOT NULL;",
        )?;
        let removed = tx.execute(
            "DELETE FROM artwork WHERE key NOT IN (
            SELECT art FROM shelf_members WHERE art IS NOT NULL
            UNION SELECT poster FROM shelf_posters
            UNION SELECT poster FROM new_movies WHERE poster IS NOT NULL)",
            [],
        )?;
        // Transfer one compressed cover at a time. If writing fails, the
        // transaction rolls back and the next open can resume the migration.
        {
            let mut query = tx.prepare(
                "SELECT key,data FROM artwork WHERE length(key)=32
                 AND length(data) BETWEEN 1 AND ?",
            )?;
            let mut rows = query.query([MAX_BYTES])?;
            while let Some(row) = rows.next()? {
                let key = ArtworkKey(row.get(0)?);
                if !self.posters.contains(key)? {
                    let bytes: Vec<u8> = row.get(1)?;
                    self.posters.store(key, &bytes)?;
                }
            }
        }
        let moved = tx.execute(
            "UPDATE artwork SET data=NULL WHERE data IS NOT NULL",
            [],
        )?;
        self.db.save("cover_scope", &scope)?;
        tx.commit()?;
        if removed > 0 || moved > 0 {
            let _ = self.db.0.execute_batch("VACUUM");
        }
        Ok(())
    }

    /// Return the last good first page without any network I/O. The flag
    /// indicates that the caller should refresh it after presenting it.
    pub fn cached_shelf(
        &self,
        shelf: Shelf,
    ) -> Result<Option<(Vec<Item>, bool)>> {
        if !self.configured() || !self.static_menu.is_null() {
            return Ok(None);
        }
        let page: Option<Vec<u8>> = self
            .db
            .0
            .query_row(
                "SELECT page FROM shelf_pages WHERE slot=? AND scope=?",
                params![shelf as i64, self.shelf_scope()?],
                |r| r.get(0),
            )
            .optional()?;
        let Some(page) = page else { return Ok(None) };
        let Some(snapshot) =
            self.db.snapshot(&page, self.transport.now(), false)?
        else {
            return Ok(None);
        };
        let stale = snapshot.stale;
        let mut data = snapshot.decode()?;
        let items = self.shelf_items(shelf, &mut data)?;
        // Empty pages have no focused card to schedule revalidation.
        if stale && items.is_empty() {
            return Ok(None);
        }
        Ok(Some((items, stale)))
    }

    fn shelf_items(
        &self,
        shelf: Shelf,
        data: &mut Value,
    ) -> Result<Vec<Item>> {
        if data.get("error").is_some()
            || data["system"].get("msgERROR").is_some()
        {
            return Err(Error::Response);
        }
        let series = matches!(
            shelf,
            Shelf::NewSeries | Shelf::PopularSeries | Shelf::TrendingSeries
        );
        let rows = data
            .get_mut("menu")
            .and_then(Value::as_array_mut)
            .ok_or(Error::Response)?;
        let mut items = Vec::new();
        let mut next = None;
        let mut seen = std::collections::HashSet::new();
        let had_rows = !rows.is_empty();
        // Filter before counting. Hidden entries, duplicates and Next must
        // never displace the hundredth visible title.
        rows.retain(|row| {
            let Some(mut item) = menu::parse_row(row, self) else {
                return false;
            };
            if item.is_next() {
                if next.is_some() {
                    return false;
                }
                next = Some(item);
                return true;
            }
            let Some(path) = &item.path else { return false };
            if (!series && item.is_folder())
                || items.len() >= MAX_TITLES
                || !seen.insert(path.clone())
            {
                return false;
            }
            item.later = item.is_folder();
            items.push(item);
            true
        });
        if had_rows && items.is_empty() {
            return Err(Error::Response);
        }
        items.extend(next);
        Ok(items)
    }

    /// Validate a complete first page before atomically updating its
    /// membership and pending download records.
    pub fn enter_shelf(
        &mut self,
        shelf: Shelf,
        folder: &Item,
    ) -> Result<Vec<Item>> {
        if !folder.is_folder() || folder.is_next() {
            return Err(Error::Unsupported);
        }
        let path = folder.path.as_deref().ok_or(Error::Unsupported)?;
        let url = self.prepare(path, &[])?;
        let page = self.page_key(&url);
        let mut fetched = false;
        let mut data = if !self.static_menu[path].is_null() {
            self.static_menu[path].clone()
        } else if !self.configured() {
            return Err(Error::Credentials);
        } else if let Some(data) =
            self.db.page(&page, self.transport.now(), false)?
        {
            data
        } else {
            fetched = true;
            self.request_api(&url, false)?
        };
        // The 100-card limit belongs to the home row, not the catalog.
        self.catalog.ingest(&data, self)?;
        let before = data["menu"].as_array().map(Vec::len);
        let items = self.shelf_items(shelf, &mut data)?;
        let trimmed = before != Some(items.len());
        let slot = shelf as i64;
        let scope = self.shelf_scope()?;
        let tx = self.db.0.unchecked_transaction()?;
        if fetched {
            self.db.store(
                &page,
                self.transport.now(),
                &data,
                !items.is_empty(),
                false,
            )?;
        } else if trimmed && self.static_menu[path].is_null() {
            tx.execute(
                "UPDATE pages SET response=? WHERE key=?",
                params![
                    serde_json::to_vec(&data).map_err(|_| Error::Response)?,
                    page
                ],
            )?;
        }
        // Adopt the previous single-shelf schema on the first successful
        // write, in the same transaction as the first reconciliation.
        let replacing_pairs: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM new_movies WHERE poster IS NOT NULL AND fanart IS NOT NULL)",
            [], |r| r.get(0))?;
        tx.execute_batch(
            "INSERT OR IGNORE INTO shelf_members
            SELECT 0, movie, poster FROM new_movies;
            DELETE FROM new_movies;",
        )?;
        tx.execute(
            "DELETE FROM pages WHERE key IN
            (SELECT page FROM shelf_pages WHERE slot=?1 AND page!=?2
             EXCEPT SELECT page FROM shelf_pages WHERE slot!=?1)",
            params![slot, page],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO shelf_pages VALUES (?,?,?)",
            params![slot, scope, page],
        )?;
        tx.execute_batch(
            "CREATE TEMP TABLE incoming(item BLOB PRIMARY KEY, art BLOB);",
        )?;
        {
            let mut add =
                tx.prepare("INSERT OR IGNORE INTO incoming VALUES (?,?)")?;
            for item in items.iter().filter(|i| !i.is_next()) {
                let Some(path) = &item.path else { continue };
                let id = self.page_key(&self.prepare(path, &[])?);
                add.execute(params![id, item.artwork_key().map(|k| k.0)])?;
            }
        }
        tx.execute(
            "DELETE FROM pages WHERE key IN (
                SELECT item FROM shelf_members WHERE slot=?1
                EXCEPT SELECT item FROM incoming
                EXCEPT SELECT item FROM shelf_members WHERE slot!=?1
            )",
            [slot],
        )?;
        tx.execute("DELETE FROM shelf_members WHERE slot=? AND item NOT IN (SELECT item FROM incoming)", [slot])?;
        tx.execute(
            "INSERT INTO shelf_members SELECT ?,item,art FROM incoming WHERE true
             ON CONFLICT(slot,item) DO UPDATE SET art=excluded.art
             WHERE shelf_members.art IS NOT excluded.art", [slot])?;
        tx.execute("DELETE FROM shelf_posters WHERE slot=?", [slot])?;
        tx.execute_batch("
            DROP TABLE incoming;
            DELETE FROM artwork WHERE key NOT IN
                (SELECT art FROM shelf_members WHERE art IS NOT NULL
                 UNION SELECT poster FROM shelf_posters);
            INSERT OR IGNORE INTO artwork(key,retry)
                SELECT DISTINCT art,coalesce(retry,0) FROM shelf_members
                LEFT JOIN session_art ON session_art.key=art WHERE art IS NOT NULL;
            DELETE FROM session_art WHERE key IN (SELECT key FROM artwork);")?;
        tx.commit()?;
        if replacing_pairs {
            let _ = self.db.0.execute_batch("VACUUM");
        }
        Ok(items)
    }

    /// Return only missing first-page images, once per shared image URL.
    /// The download path rechecks membership and cooldown before sending.
    pub fn missing_artwork(
        &self,
        items: &[Item],
    ) -> Result<Vec<(Item, Artwork)>> {
        let mut stmt = self.db.0.prepare(
            "SELECT key FROM artwork WHERE data IS NULL AND retry<=?",
        )?;
        let mut missing = stmt
            .query_map([self.transport.now()], |r| {
                r.get::<_, [u8; 32]>(0).map(ArtworkKey)
            })?
            .collect::<rusqlite::Result<std::collections::HashSet<_>>>()?;
        let mut jobs = Vec::new();
        for item in items {
            if !item.is_next()
                && item.poster.is_some()
                && let Some(key) = item.artwork_key()
                && missing.remove(&key)
                && !self.posters.contains(key)?
            {
                jobs.push((item.clone(), Artwork::Poster));
            }
        }
        Ok(jobs)
    }

    /// Read a display image without sending any request.
    pub fn cached_artwork(
        &self,
        movie: &Item,
        kind: Artwork,
    ) -> Result<Option<RgbImage>> {
        let Some(key) = movie.artwork_key_for(kind) else { return Ok(None) };
        self.posters.load(key, |bytes| kind.decode(bytes))
    }

    /// Remove compressed poster files and allow their downloads again.
    /// Catalog entries, watch history and service rate limits stay intact.
    pub fn clear_posters(&self) -> Result<()> {
        self.posters.clear()?;
        self.db.0.execute_batch(
            "UPDATE artwork SET data=NULL, retry=0;
             DELETE FROM session_art;",
        )?;
        Ok(())
    }

    /// Download at most one missing poster. A previous display or fill
    /// job may have saved the same image since this request was queued.
    /// No credentials, account identifiers or API headers go to the CDN.
    pub fn cache_artwork(
        &mut self,
        movie: &Item,
        kind: Artwork,
    ) -> Result<Option<RgbImage>> {
        let Some(url) = kind.url(movie) else { return Ok(None) };
        let Some(key) = movie.artwork_key_for(kind) else { return Ok(None) };
        if kind != Artwork::Poster || self.posters.contains(key)? {
            return Ok(None);
        }
        let id = key.bytes();
        // A series directory has temporary children but its own art is
        // persistent. Search may also fill a shared first-page entry.
        let persistent: bool = self.db.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM artwork WHERE key=?)",
            [&id],
            |r| r.get(0),
        )?;
        let table = if movie.temporary_art && !persistent {
            self.db.0.execute(
                "INSERT OR IGNORE INTO session_art(key) VALUES (?)",
                [&id],
            )?;
            self.db.0.execute(
                "DELETE FROM session_art WHERE rowid IN
                 (SELECT rowid FROM session_art ORDER BY rowid DESC LIMIT -1 OFFSET 12)",[])?;
            "session_art"
        } else {
            "artwork"
        };
        let pending: bool = self.db.0.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM {table}
             WHERE key=? AND data IS NULL AND retry<=?)"
            ),
            params![id, self.transport.now()],
            |r| r.get(0),
        )?;
        if !pending {
            return Ok(None);
        }
        self.check_wait()?;
        if !self.configured() || self.settings.kodi_user_agent.is_empty() {
            return Err(Error::Credentials);
        }
        // A broken poster must not be retried on every focus change.
        self.db.0.execute(
            &format!("UPDATE {table} SET retry=? WHERE key=?"),
            params![self.transport.now().saturating_add(3600), id],
        )?;
        let request = Request::get(url)
            .header("User-Agent", &self.settings.kodi_user_agent);
        let response = self.send(request, Vec::new())?;
        let pixels = kind.decode(response.body())?;
        self.posters.store(key, response.body())?;
        self.db.0.execute(
            &format!("UPDATE {table} SET retry=0 WHERE key=?"),
            [id],
        )?;
        Ok(Some(pixels))
    }
}
