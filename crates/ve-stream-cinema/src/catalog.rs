//! A shared index of titles, separate from account state and API deadlines.
use std::path::Path;

use ring::digest::{SHA256, digest};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use crate::{ArtworkKey, Client, Error, Item, Result, SearchKind, menu};

pub(super) struct Catalog(Connection);

pub(super) struct Localized {
    pub title: String,
    pub plot: String,
    pub poster: Option<ArtworkKey>,
}

// Keep leading zeroes, IMDb prefixes and opaque SC identifiers. A path,
// signed URL or query string is never an ID in the shared database.
fn id(value: &Value) -> Option<String> {
    if let Some(number) = value.as_u64().filter(|n| *n > 0) {
        return Some(number.to_string());
    }
    identifier(value.as_str()?).map(str::to_owned)
}

fn identifier(text: &str) -> Option<&str> {
    let text = text.trim();
    (!matches!(text, "" | "0" | "-1" | "null" | "." | "..")
        && text.len() <= 128
        && text.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')
        }))
    .then_some(text)
}

fn external(row: &Value, key: &str) -> Option<String> {
    id(&row["unique_ids"][key]).or_else(|| id(&row["info"]["unique_ids"][key]))
}

fn numeric(text: &str) -> Option<u32> {
    text.parse().ok().filter(|n| (1..=999_999_999).contains(n))
}

pub(super) fn tmdb_id(row: &Value) -> Option<u32> {
    numeric(&external(row, "tmdb")?)
}

impl Client {
    /// Resolve a title, including bookmarks saved before IDs were retained.
    /// Never match by display name or mistake an episode for a movie.
    pub fn title_tmdb_id(&self, item: &Item) -> Result<Option<u32>> {
        if !item.can_bookmark() || item.episode().is_some() {
            return Ok(None);
        }
        if let Some(id) = item.labels().tmdb_id {
            return Ok(Some(id));
        }
        let Some(path) = item.path.as_deref() else { return Ok(None) };
        let path =
            path.split('?').next().unwrap_or_default().trim_end_matches('/');
        let route = digest(&SHA256, path.as_bytes());
        let kind = if item.is_folder() { "series" } else { "movie" };
        let id: Option<String> = self
            .catalog
            .0
            .query_row(
                "SELECT tmdb_id FROM media WHERE kind=? AND route_hash=?
             AND season=-1 AND episode=-1 AND tmdb_id IS NOT NULL",
                params![kind, route.as_ref()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(id.as_deref().and_then(numeric))
    }
}

struct Key {
    kind: &'static str,
    sc: Option<String>,
    season: i64,
    episode: i64,
    route: ring::digest::Digest,
}

pub(super) fn category(row: &Value) -> Option<SearchKind> {
    let path = row["url"].as_str()?;
    let media = menu::media_type(row);
    match row["type"].as_str()? {
        "video" if path.starts_with("/Play/") => {
            if menu::episode(row).is_some() || media == Some("episode") {
                Some(SearchKind::Series)
            } else {
                Some(SearchKind::Movies)
            }
        }
        "dir" | "hpdir"
            if path.starts_with("/FGet/")
                || matches!(media, Some("tvshow" | "series" | "season")) =>
        {
            Some(SearchKind::Series)
        }
        _ => None,
    }
}

fn key(row: &Value, item: &Item) -> Option<Key> {
    let path = item.path.as_deref()?.split('?').next()?.trim_end_matches('/');
    let (kind, season, episode) = match category(row)? {
        SearchKind::Movies => ("movie", -1, -1),
        SearchKind::Series if item.is_show() => ("series", -1, -1),
        SearchKind::Series => {
            let (s, e) = item.episode()?;
            ("episode", i64::from(s), i64::from(e))
        }
    };
    // Opaque /Play/ and /FGet/ tokens are not SC IDs. Store only a
    // fingerprint so an ID-less menu can reuse the same local metadata.
    let sc = external(row, "sc").or_else(|| id(&row["id"]));
    let route = digest(&SHA256, path.as_bytes());
    Some(Key { kind, sc, season, episode, route })
}

impl Catalog {
    pub(super) fn open(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir).map_err(|_| Error::Profile)?;
        let db = Connection::open(dir.join("catalog.sqlite"))?;
        // Incremental indexing only grows these tables. Reclaim disk space
        // on explicit clears without rewriting the remaining titles.
        db.execute_batch("
            PRAGMA foreign_keys=ON;
            PRAGMA auto_vacuum=FULL;
            CREATE TABLE IF NOT EXISTS media (
                id INTEGER PRIMARY KEY,
                kind TEXT NOT NULL CHECK(kind IN ('movie','series','episode')),
                sc_id TEXT, season INTEGER NOT NULL, episode INTEGER NOT NULL,
                route_hash BLOB NOT NULL CHECK(length(route_hash)=32),
                tvdb_id TEXT, imdb_id TEXT, trakt_id TEXT,
                tmdb_id TEXT, csfd_id TEXT, year INTEGER, duration_seconds INTEGER,
                UNIQUE(kind,route_hash,season,episode),
                UNIQUE(kind,sc_id,season,episode)
            );
            CREATE INDEX IF NOT EXISTS by_tvdb ON media(tvdb_id) WHERE tvdb_id IS NOT NULL;
            CREATE INDEX IF NOT EXISTS by_imdb ON media(imdb_id) WHERE imdb_id IS NOT NULL;
            CREATE INDEX IF NOT EXISTS by_trakt ON media(trakt_id) WHERE trakt_id IS NOT NULL;
            CREATE INDEX IF NOT EXISTS by_tmdb ON media(tmdb_id) WHERE tmdb_id IS NOT NULL;
            CREATE TABLE IF NOT EXISTS media_text (
                media_id INTEGER NOT NULL REFERENCES media(id) ON DELETE CASCADE,
                lang TEXT NOT NULL, title TEXT, plot TEXT,
                poster_hash BLOB CHECK(length(poster_hash)=32),
                PRIMARY KEY(media_id,lang)
            ) WITHOUT ROWID;
            CREATE INDEX IF NOT EXISTS by_poster ON media_text(poster_hash)
                WHERE poster_hash IS NOT NULL;
        ")?;
        Ok(Self(db))
    }

    // A one-time backfill for each existing private profile. The marker
    // survives a manual clear, so startup alone cannot undo a deletion.
    pub(super) fn import_shelves(&self, client: &Client) -> Result<()> {
        if client.db.load::<bool>("catalog_imported")? == Some(true) {
            return Ok(());
        }
        let mut stmt = client.db.0.prepare(
            "SELECT response FROM pages
             WHERE key IN (SELECT page FROM shelf_pages)",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let data = serde_json::from_slice(&row.get::<_, Vec<u8>>(0)?)
                .map_err(|_| Error::Profile)?;
            self.ingest(&data, client)?;
        }
        client.db.save("catalog_imported", &true)
    }

    pub(super) fn ingest(&self, data: &Value, client: &Client) -> Result<()> {
        let Some(rows) = data["menu"].as_array() else { return Ok(()) };
        if data.get("error").is_some()
            || data["system"].get("msgERROR").is_some()
        {
            return Ok(());
        }
        let tx = self.0.unchecked_transaction()?;
        {
            // A new route can be seen first without IDs. When it later
            // names an existing title, remove only that redundant stub
            // before updating the canonical title's route in the same tx.
            let mut collapse = tx.prepare_cached(
                "
                DELETE FROM media
                WHERE kind=?1 AND route_hash=?2 AND season=?3 AND episode=?4
                  AND sc_id IS NULL AND EXISTS (
                    SELECT 1 FROM media WHERE kind=?1 AND sc_id=?5
                    AND season=?3 AND episode=?4)",
            )?;
            // Avoid touching the indexes and poster references every time
            // the same search or season page is reused from the API cache.
            let mut upsert = tx.prepare_cached("
                INSERT INTO media(kind,sc_id,season,episode,route_hash,tvdb_id,
                    imdb_id,trakt_id,tmdb_id,csfd_id,year,duration_seconds)
                VALUES(?,?,?,?,?,?,?,?,?,?,?,?)
                ON CONFLICT DO UPDATE SET
                    route_hash=excluded.route_hash,
                    sc_id=coalesce(excluded.sc_id,sc_id),
                    tvdb_id=coalesce(excluded.tvdb_id,tvdb_id),
                    imdb_id=coalesce(excluded.imdb_id,imdb_id),
                    trakt_id=coalesce(excluded.trakt_id,trakt_id),
                    tmdb_id=coalesce(excluded.tmdb_id,tmdb_id),
                    csfd_id=coalesce(excluded.csfd_id,csfd_id),
                    year=coalesce(excluded.year,year),
                    duration_seconds=coalesce(excluded.duration_seconds,duration_seconds)
                WHERE route_hash IS NOT excluded.route_hash
                   OR sc_id IS NOT coalesce(excluded.sc_id,sc_id)
                   OR tvdb_id IS NOT coalesce(excluded.tvdb_id,tvdb_id)
                   OR imdb_id IS NOT coalesce(excluded.imdb_id,imdb_id)
                   OR trakt_id IS NOT coalesce(excluded.trakt_id,trakt_id)
                   OR tmdb_id IS NOT coalesce(excluded.tmdb_id,tmdb_id)
                   OR csfd_id IS NOT coalesce(excluded.csfd_id,csfd_id)
                   OR year IS NOT coalesce(excluded.year,year)
                   OR duration_seconds IS NOT coalesce(excluded.duration_seconds,duration_seconds)")?;
            let mut translate = tx.prepare_cached(
                "
                INSERT INTO media_text(media_id,lang,title,plot,poster_hash)
                SELECT id,?,nullif(?,''),nullif(?,''),? FROM media
                WHERE kind=? AND route_hash=? AND season=? AND episode=?
                ON CONFLICT(media_id,lang) DO UPDATE SET
                    title=coalesce(excluded.title,title),
                    plot=coalesce(excluded.plot,plot),
                    poster_hash=coalesce(excluded.poster_hash,poster_hash)
                WHERE title IS NOT coalesce(excluded.title,title)
                   OR plot IS NOT coalesce(excluded.plot,plot)
                   OR poster_hash IS NOT coalesce(excluded.poster_hash,poster_hash)",
            )?;
            for row in rows {
                let Some(item) = menu::source_row(row, client) else {
                    continue;
                };
                let Some(k) = key(row, &item) else { continue };
                let year = item.labels().year.parse::<u32>().ok();
                if let Some(sc) = &k.sc {
                    collapse.execute(params![
                        k.kind,
                        k.route.as_ref(),
                        k.season,
                        k.episode,
                        sc
                    ])?;
                }
                upsert.execute(params![
                    k.kind,
                    k.sc,
                    k.season,
                    k.episode,
                    k.route.as_ref(),
                    external(row, "tvdb"),
                    external(row, "imdb"),
                    external(row, "trakt"),
                    external(row, "tmdb"),
                    external(row, "csfd"),
                    year,
                    item.duration_seconds(),
                ])?;
                translate.execute(params![
                    client.settings.lang,
                    item.labels().name,
                    item.summary(),
                    item.artwork_key().map(ArtworkKey::bytes),
                    k.kind,
                    k.route.as_ref(),
                    k.season,
                    k.episode,
                ])?;
            }
        }
        Ok(tx.commit()?)
    }

    pub(super) fn lookup(
        &self,
        row: &Value,
        item: &Item,
        lang: &str,
    ) -> Result<Option<Localized>> {
        let Some(k) = key(row, item) else { return Ok(None) };
        let mut stmt = self.0.prepare_cached("
            SELECT coalesce(t.title,''),coalesce(t.plot,''),t.poster_hash
            FROM media m JOIN media_text t ON t.media_id=m.id
            WHERE m.id=coalesce(
                (SELECT id FROM media WHERE kind=?1 AND sc_id=?2 AND season=?3 AND episode=?4),
                (SELECT id FROM media WHERE kind=?1 AND route_hash=?5 AND season=?3 AND episode=?4)
            ) AND t.lang=?6")?;
        Ok(stmt
            .query_row(
                params![
                    k.kind,
                    k.sc,
                    k.season,
                    k.episode,
                    k.route.as_ref(),
                    lang
                ],
                |r| {
                    Ok(Localized {
                        title: r.get(0)?,
                        plot: r.get(1)?,
                        poster: r
                            .get::<_, Option<[u8; 32]>>(2)?
                            .map(ArtworkKey::from_bytes),
                    })
                },
            )
            .optional()?)
    }

    pub(super) fn count(&self, kind: SearchKind) -> Result<usize> {
        Ok(self.0.query_row(
            "SELECT count(*) FROM media WHERE (kind='movie')=?",
            [kind == SearchKind::Movies],
            |r| r.get(0),
        )?)
    }

    pub(super) fn clear(&self, kind: SearchKind) -> Result<()> {
        self.0.execute(
            "DELETE FROM media WHERE (kind='movie')=?",
            [kind == SearchKind::Movies],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        SearchKind::{Movies, Series},
        cache::Database,
    };
    use serde_json::json;

    #[test]
    fn title_ids_survive_sparse_menus_and_ignore_episode_ids() {
        let dir = tempfile::tempdir().unwrap();
        let client = Client::open(dir.path()).unwrap();
        let page = json!({"menu":[
            {"type":"dir","url":"/FGet/8","title":"Stars",
             "info":{"mediatype":"tvshow","unique_ids":{"tmdb":"1396"}}},
            {"type":"video","url":"/Play/8","title":"Stars","unique_ids":{"tmdb":550}},
            {"type":"video","url":"/Play/8/1/1","title":"Pilot","unique_ids":{"tmdb":1396}}
        ]});
        let rows = menu::parse(&page, &client).unwrap();
        assert_eq!(client.title_tmdb_id(&rows[0]).unwrap(), Some(1396));
        assert_eq!(client.title_tmdb_id(&rows[1]).unwrap(), Some(550));
        assert_eq!(client.title_tmdb_id(&rows[2]).unwrap(), None);
        client.catalog.ingest(&page, &client).unwrap();
        let old = menu::parse(&json!({"menu":[
            {"type":"dir","url":"/FGet/8/?page=1","title":"Stars"},
            {"type":"video","url":"/Play/8","title":"Stars"},
            {"type":"video","url":"/Play/9","title":"Stars","unique_ids":{"tmdb":0}}
        ]}),&client).unwrap();
        assert_eq!(client.title_tmdb_id(&old[0]).unwrap(), Some(1396));
        assert_eq!(client.title_tmdb_id(&old[1]).unwrap(), Some(550));
        assert_eq!(client.title_tmdb_id(&old[2]).unwrap(), None);
    }

    #[test]
    fn indexes_titles_and_episodes_without_account_or_stream_fields() {
        let dir = tempfile::tempdir().unwrap();
        let public = dir.path().join("shared");
        let c = Client::open_with_storage(dir.path(), &public, b"{}").unwrap();
        let page = json!({"menu":[
            {"type":"video", "url":"/Play/abc?key=private-data",
                "id":"different", "unique_ids":{"sc":"abc","tvdb":"003",
                    "imdb":"tt0123","trakt":64,"tmdb":"90","csfd":7},
                "info":{"mediatype":"movie","duration":4567,"year":2024},
                "i18n_info":{"sk":{"title":"Film","plot":"A plot"}},
                "i18n_art":{"sk":{"poster":"https://img.stream-cinema.online/movie.jpg"}},
                "stream_info":{"filename":"private-data"},
                "strms":[{"url":"private-data"}]},
            {"type":"dir","url":"/FGet/opaque-token","title":"Show","id":"abc",
                "info":{"mediatype":"tvshow","season":5,"episode":3}},
            {"type":"dir","url":"/FGet/abc/1","title":"Season 01",
                "info":{"mediatype":"season","season":1,"episode":12}},
            {"type":"video","url":"/Play/opaque-token/1/1","title":"Pilot",
                "info":{"mediatype":"episode","season":1,"episode":1},
                "unique_ids":{"sc":"abc"}},
            {"type":"video","url":"/Play/abc/1/2","title":"Second",
                "unique_ids":{"sc":"abc"}},
            {"type":"video","url":"/Play/abc/0/1","title":"Special",
                "unique_ids":{"sc":"abc"}},
            {"type":"video","url":"/Play/b","title":"Hidden","visible":false},
            {"type":"next","url":"/FGet/next","title":"Next"},
            {"type":"dir","url":"/FMovies","title":"Movies","id":"movies"}
        ]});
        let catalog = &c.catalog;
        catalog.ingest(&page, &c).unwrap();
        let written = catalog.0.total_changes();
        catalog.ingest(&page, &c).unwrap();
        assert_eq!(catalog.0.total_changes(), written);
        assert_eq!(catalog.count(Movies).unwrap(), 1);
        assert_eq!(catalog.count(Series).unwrap(), 4);
        let title = menu::parse(&page, &c).unwrap().remove(0);
        let hash = title.artwork_key().unwrap().bytes();
        let movie: bool = catalog.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM media m JOIN media_text t ON t.media_id=m.id
              WHERE kind='movie' AND sc_id='abc' AND tvdb_id='003'
              AND imdb_id='tt0123' AND trakt_id='64' AND tmdb_id='90'
              AND csfd_id='7' AND year=2024 AND duration_seconds=4567
              AND title='Film' AND plot='A plot' AND poster_hash=?)",
            [hash],|r|r.get(0)).unwrap();
        assert!(movie);
        let episodes: usize = catalog
            .0
            .query_row(
                "SELECT count(*) FROM media e JOIN media s ON s.sc_id=e.sc_id
             WHERE e.kind='episode' AND s.kind='series' AND s.sc_id='abc'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(episodes, 3);
        let bytes = std::fs::read(public.join("catalog.sqlite")).unwrap();
        assert!(!bytes.windows(12).any(|s| s == b"private-data"));
        assert!(!bytes.windows(12).any(|s| s == b"opaque-token"));
        catalog.clear(Series).unwrap();
        assert_eq!(catalog.count(Series).unwrap(), 0);
        assert_eq!(catalog.count(Movies).unwrap(), 1);
        let localized: usize = catalog
            .0
            .query_row("SELECT count(*) FROM media_text", [], |r| r.get(0))
            .unwrap();
        assert_eq!(localized, 1);
        catalog.clear(Movies).unwrap();
        assert_eq!(catalog.count(Movies).unwrap(), 0);
    }

    #[test]
    fn new_route_without_an_id_can_later_merge_with_an_existing_title() {
        let dir = tempfile::tempdir().unwrap();
        let c = Client::open(dir.path()).unwrap();
        let old = json!({"menu":[{"type":"video","id":43,"title":"Film",
            "url":"/Play/old","info":{"plot":"A plot"}}]});
        let sparse = json!({"menu":[{"type":"video","url":"/Play/new"}]});
        let mut identified = sparse.clone();
        identified["menu"][0]["unique_ids"] = json!({"sc":"43"});
        for data in [&old, &sparse, &identified, &sparse] {
            c.catalog.ingest(data, &c).unwrap();
        }
        assert_eq!(c.catalog.count(Movies).unwrap(), 1);
        let item = menu::parse(&sparse, &c).unwrap().remove(0);
        assert_eq!(item.title(), "Film");
        assert_eq!(item.summary(), "A plot");
    }

    #[test]
    fn sparse_page_reuses_only_current_language_and_current_poster() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Client::open(dir.path()).unwrap();
        let mut full = json!({"menu":[{
            "type":"video","url":"/Play/1","title":"Film",
            "info":{"plot":"First plot","unique_ids":{"imdb":"tt0001"}},
            "art":{"poster":"https://img.stream-cinema.online/1.jpg"}
        }]});
        let sparse =
            json!({"menu":[{"type":"video","url":"/Play/1?filter=updated"}]});
        c.catalog.ingest(&full, &c).unwrap();
        let old = menu::parse(&full, &c).unwrap().remove(0);
        c.catalog.ingest(&sparse, &c).unwrap();
        let restored = menu::parse(&sparse, &c).unwrap().remove(0);
        assert_eq!(restored.title(), "Film");
        assert_eq!(restored.summary(), "First plot");
        assert_eq!(restored.artwork_key(), old.artwork_key());
        assert!(restored.poster.is_none());
        full["menu"][0]["art"]["poster"] =
            json!("https://img.stream-cinema.online/2.jpg");
        let changed = menu::parse(&full, &c).unwrap().remove(0);
        assert_ne!(changed.artwork_key(), old.artwork_key());
        c.catalog.ingest(&full, &c).unwrap();
        let updated = menu::parse(&sparse, &c).unwrap().remove(0);
        assert_eq!(updated.artwork_key(), changed.artwork_key());
        c.settings.lang = "en".into();
        assert!(menu::parse(&sparse, &c).unwrap().is_empty());
        c.catalog.ingest(&full, &c).unwrap();
        assert_eq!(c.catalog.count(Movies).unwrap(), 1);
    }

    #[test]
    fn import_saved_shelves_once_does_not_reverse_a_clear() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        db.store(
            &[1],
            0,
            &json!({"menu":[
                {"type":"video","url":"/Play/one","title":"Saved"}
            ]}),
            true,
            false,
        )
        .unwrap();
        db.0.execute("INSERT INTO shelf_pages VALUES(0,X'00',X'01')", [])
            .unwrap();
        drop(db);
        let c = Client::open(dir.path()).unwrap();
        assert_eq!(c.catalog.count(Movies).unwrap(), 1);
        c.catalog.clear(Movies).unwrap();
        drop(c);
        let c = Client::open(dir.path()).unwrap();
        assert_eq!(c.catalog.count(Movies).unwrap(), 0);
    }

    #[test]
    #[ignore = "large offline catalog trial"]
    fn catalog_with_one_hundred_thousand_movies() {
        let dir = tempfile::tempdir().unwrap();
        let c = Client::open(dir.path()).unwrap();
        for i in 0..200 {
            let rows=(1..=500).map(|j|{
                let id=i*500+j;
                json!({"type":"video","url":format!("/Play/{id}"),
                    "title":format!("Movie {id}"),
                    "unique_ids":{"sc":id,"imdb":format!("tt{id:08}"),
                        "tvdb":id,"trakt":id,"tmdb":id},
                    "art":{"poster":format!("https://img.stream-cinema.online/{id}.jpg")}})
            }).collect::<Vec<_>>();
            c.catalog.ingest(&json!({"menu":rows}), &c).unwrap();
        }
        assert_eq!(c.catalog.count(Movies).unwrap(), 100_000);
        let item = menu::parse(
            &json!({"menu":[{"type":"video","url":"/Play/99876"}]}),
            &c,
        )
        .unwrap()
        .remove(0);
        assert_eq!(item.title(), "Movie 99876");
        assert!(item.artwork_key().is_some());
        c.catalog.clear(Movies).unwrap();
        assert_eq!(c.catalog.count(Movies).unwrap(), 0);
    }
}
