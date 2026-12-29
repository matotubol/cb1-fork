//! Private resume points survive expiration of the catalog and artwork.
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rusqlite::{CachedStatement, params};
use serde::{Deserialize, Serialize};

use super::{Item, ItemKind, MovieLabels};
use crate::{ArtworkKey, Client, Error, Result, SearchKind};

/// Confirmed playback time or a queued episode (both times zero).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    /// Last confirmed playhead.
    pub position_ms: i64,
    /// Length of the selected original.
    pub duration_ms: i64,
    /// Season and episode, including specials.
    pub episode: Option<(u32, u32)>,
    /// A later episode was present in the same episode listing.
    pub more_episodes: bool,
}

// Keep the menu route. Never save a stream descriptor or helper session.
#[derive(Serialize, Deserialize)]
struct Entry {
    path: String,
    title: String,
    summary: String,
    labels: MovieLabels,
    poster: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    poster_key: Option<[u8; 32]>,
    progress: Progress,
}

impl Item {
    /// Recover the directory behind an episode, including older resume
    /// cards. The show route is opaque and must never be guessed from /Play.
    pub fn show_folder(&self) -> Option<Self> {
        let path = self.show_key.as_ref().filter(|p| super::directory(p))?;
        let mut show = self.clone();
        show.path = Some(path.clone());
        show.kind = ItemKind::Show;
        show.show_key = None;
        show.progress = None;
        show.more_episodes = false;
        show.title.clone_from(&self.labels.name);
        Some(show)
    }

    /// Only items on the private resume shelf carry a saved position.
    pub fn progress(&self) -> Option<Progress> {
        self.progress
    }

    /// Use the show's identity and cover while retaining the episode's
    /// playable route. A resumed card already carries that identity.
    pub fn with_show(mut self, show: &Item, episodes: &[Item]) -> Self {
        if show.is_folder() && show.can_bookmark() && self.is_video() {
            self.show_key.clone_from(&show.path);
            self.labels.clone_from(&show.labels);
            if show.artwork().is_some() {
                self.poster.clone_from(&show.poster);
                self.cached_poster_key = show.cached_poster_key;
            }
            if self.summary.is_empty() {
                self.summary.clone_from(&show.summary);
            }
            self.more_episodes = self.episode().is_some_and(|(season, n)| {
                episodes.iter().any(|other| {
                    other.path.is_some()
                        && other
                            .episode()
                            .is_some_and(|(s, e)| s == season && e > n)
                })
            });
        }
        self
    }
}

/// History bound to one viewer, independently of the TV's current screen.
#[derive(Debug)]
pub struct History<'a> {
    client: &'a Client,
    owner: Vec<u8>,
}

// Keep the statement checked out for an entire phone page.
struct Checkpoints<'a> {
    owner: &'a [u8],
    query: CachedStatement<'a>,
}

impl Checkpoints<'_> {
    fn get(&mut self, item: &Item) -> Result<Option<Entry>> {
        let series = item.is_folder() || item.show_key.is_some();
        let Some(key) = item.show_key.as_ref().or(item.path.as_ref()) else {
            return Ok(None);
        };
        let mut rows = self.query.query(params![self.owner, series, key])?;
        let Some(row) = rows.next()? else { return Ok(None) };
        let bytes = row.get_ref(0)?.as_blob().map_err(|_| Error::Profile)?;
        serde_json::from_slice(bytes).map(Some).map_err(|_| Error::Profile)
    }
}

impl Client {
    /// Scope a phone's reads and checkpoints to an existing local viewer.
    pub fn history_for(
        &self,
        profile: &crate::Profile,
    ) -> Result<History<'_>> {
        if !self.profiles()?.contains(profile) {
            return Err(Error::Login);
        }
        Ok(History { client: self, owner: profile.owner.to_vec() })
    }

    /// History for the active TV viewer.
    pub fn history(&self) -> Result<History<'_>> {
        Ok(History { client: self, owner: self.library_owner()? })
    }

    /// Match the TV viewer's saved episode against this directory.
    pub fn episode_progress(
        &self,
        show: &Item,
        episodes: &[Item],
    ) -> Result<Option<(usize, Progress)>> {
        if !self.signed_in() {
            return Ok(None);
        }
        self.history()?.episode_progress(show, episodes)
    }

    /// Read completion marks for the current TV viewer.
    pub fn seen(&self, items: &[Item]) -> Result<Vec<bool>> {
        if !self.signed_in() {
            return Ok(Vec::new());
        }
        self.history()?.seen(items)
    }

    /// Update the current TV viewer's progress.
    pub fn save_progress(
        &self,
        kind: SearchKind,
        item: &Item,
        time_ms: Option<(i64, i64)>,
    ) -> Result<()> {
        self.history()?.save_progress(kind, item, time_ms)
    }

    /// Read the current TV viewer's unfinished titles.
    pub fn continue_watching(&self, kind: SearchKind) -> Result<Vec<Item>> {
        if !self.signed_in() {
            return Ok(Vec::new());
        }
        self.history()?.continue_watching(kind)
    }

    /// Whether the current viewer has an unfinished title in this tab.
    pub fn has_progress(&self, kind: SearchKind) -> Result<bool> {
        if !self.signed_in() {
            return Ok(false);
        }
        Ok(self.db.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM watching WHERE owner=? AND series=?)",
            params![self.library_owner()?, kind == SearchKind::Series],
            |r| r.get(0),
        )?)
    }
}

impl History<'_> {
    fn searches_key(&self) -> String {
        format!("searches/{}", URL_SAFE_NO_PAD.encode(&self.owner))
    }

    /// Recent TV queries for this viewer, newest first across both kinds.
    pub fn recent_searches(&self) -> Result<Vec<String>> {
        Ok(self.client.db.load(&self.searches_key())?.unwrap_or_default())
    }

    /// Keep a single bounded record in the private profile database.
    pub fn remember_search(&self, query: &str) -> Result<()> {
        let query = query.trim();
        if query.is_empty() || query.chars().count() > 100 {
            return Ok(());
        }
        let mut recent = self.recent_searches()?;
        if recent.first().is_some_and(|s| s == query) {
            return Ok(());
        }
        let lower = query.to_lowercase();
        recent.retain(|s| s.to_lowercase() != lower);
        recent.insert(0, query.to_owned());
        recent.truncate(100);
        self.client.db.save(&self.searches_key(), &recent)
    }

    /// Bookmark indicators scoped to this viewer, including whole shows.
    pub fn saved(&self, items: &[Item]) -> Result<Vec<bool>> {
        super::library::saved(self.client, &self.owner, items)
    }

    /// Match the signed-in viewer's saved episode against this directory.
    /// The folder may contain several seasons or only one page of episodes.
    pub fn episode_progress(
        &self,
        show: &Item,
        episodes: &[Item],
    ) -> Result<Option<(usize, Progress)>> {
        if !show.is_folder() {
            return Ok(None);
        }
        let Some(entry) = self.checkpoints()?.get(show)? else {
            return Ok(None);
        };
        Ok(episodes
            .iter()
            .position(|i| i.is_video() && i.path.as_ref() == Some(&entry.path))
            .map(|index| (index, entry.progress)))
    }

    /// Completed movie or episode routes on the current page. Never
    /// annotate the shared catalog with private playback state.
    pub fn seen(&self, items: &[Item]) -> Result<Vec<bool>> {
        let owner = &self.owner;
        let mut query = self.client.db.0.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM seen WHERE owner=? AND path=?)",
        )?;
        items
            .iter()
            .map(|item| {
                if !item.is_video() {
                    return Ok(false);
                }
                Ok(query
                    .query_row(params![owner, item.path], |row| row.get(0))?)
            })
            .collect()
    }

    /// Save a confirmed position, or mark the specific title as finished.
    pub fn save_progress(
        &self,
        kind: SearchKind,
        item: &Item,
        time_ms: Option<(i64, i64)>,
    ) -> Result<()> {
        if let Some((position, duration)) = time_ms
            && (position <= 0 || position >= duration)
        {
            return Err(Error::Unsupported);
        }
        self.write(kind, item, time_ms, None)
    }

    /// Mark an episode seen and replace its card atomically. The next
    /// original has no confirmed duration or playhead until it starts.
    pub fn finish_episode(&self, item: &Item, next: &Item) -> Result<()> {
        if item.show_key.is_none()
            || item.show_key != next.show_key
            || item.same_entry(next)
            || !next.is_video()
        {
            return Err(Error::Unsupported);
        }
        self.write(SearchKind::Series, item, None, Some(next))
    }

    fn write(
        &self,
        kind: SearchKind,
        item: &Item,
        time_ms: Option<(i64, i64)>,
        next: Option<&Item>,
    ) -> Result<()> {
        let path = item
            .path
            .as_deref()
            .filter(|_| item.is_video())
            .ok_or(Error::Unsupported)?;
        let series = kind == SearchKind::Series;
        let key = item.show_key.as_deref().unwrap_or(path);
        let owner = &self.owner;
        let tx = self.client.db.0.unchecked_transaction()?;
        if time_ms.is_none() {
            tx.execute(
                "INSERT OR IGNORE INTO seen VALUES (?,?)",
                params![owner, path],
            )?;
            if next.is_none() {
                tx.execute(
                    "DELETE FROM watching WHERE owner=? AND series=? AND title_key=?",
                    params![owner, series, key],
                )?;
                return Ok(tx.commit()?);
            }
        }
        let item = next.unwrap_or(item);
        let (position_ms, duration_ms) = time_ms.unwrap_or_default();
        let entry = Entry {
            path: item.path.clone().ok_or(Error::Unsupported)?,
            title: item.title.clone(),
            summary: item.summary.clone(),
            labels: item.labels.clone(),
            poster: item.poster.clone(),
            poster_key: item.cached_poster_key.map(ArtworkKey::bytes),
            progress: Progress {
                position_ms,
                duration_ms,
                episode: item.episode().filter(|_| series),
                more_episodes: series && item.more_episodes,
            },
        };
        let data = serde_json::to_vec(&entry).map_err(|_| Error::Profile)?;
        // REPLACE allocates a fresh rowid even within the same second.
        tx.execute(
            "INSERT OR REPLACE INTO watching VALUES (?,?,?,?)",
            params![owner, series, key, data],
        )?;
        tx.execute(
            "DELETE FROM watching WHERE rowid IN
             (SELECT rowid FROM watching WHERE owner=? AND series=?
              ORDER BY rowid DESC LIMIT -1 OFFSET 100)",
            params![owner, series],
        )?;
        Ok(tx.commit()?)
    }

    /// Read the latest playable item per movie or show, most recent first.
    pub fn continue_watching(&self, kind: SearchKind) -> Result<Vec<Item>> {
        let series = kind == SearchKind::Series;
        let mut stmt = self.client.db.0.prepare(
            "SELECT title_key, entry FROM watching WHERE owner=? AND series=?
             ORDER BY rowid DESC",
        )?;
        let mut rows = stmt.query(params![&self.owner, series])?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            let entry: Entry =
                serde_json::from_slice(&row.get::<_, Vec<u8>>(1)?)
                    .map_err(|_| Error::Profile)?;
            let show = series.then(|| row.get(0)).transpose()?;
            items.push(self.restore(entry, show)?);
        }
        Ok(items)
    }

    /// Look up the selected movie or show without building an entire
    /// Continue Watching shelf. Shows keep the saved episode's own route.
    pub fn resume(&self, item: &Item) -> Result<Option<Item>> {
        let Some(entry) = self.checkpoints()?.get(item)? else {
            return Ok(None);
        };
        let show = if item.is_folder() {
            item.path.clone()
        } else {
            item.show_key.clone()
        };
        self.restore(entry, show).map(Some)
    }

    /// Check only the titles on this page. Avoid hydrating additional
    /// menu cards and doing artwork lookups when all we need is a label.
    pub fn resume_points(
        &self,
        items: &[Item],
    ) -> Result<Vec<Option<Progress>>> {
        let mut checkpoints = self.checkpoints()?;
        items
            .iter()
            .map(|item| {
                if !item.can_bookmark() || item.progress().is_some() {
                    return Ok(None);
                }
                Ok(checkpoints.get(item)?.map(|e| e.progress))
            })
            .collect()
    }

    fn checkpoints(&self) -> Result<Checkpoints<'_>> {
        let query = self.client.db.0.prepare_cached(
            "SELECT entry FROM watching WHERE owner=? AND series=? AND title_key=?",
        )?;
        Ok(Checkpoints { owner: &self.owner, query })
    }

    fn restore(&self, entry: Entry, show: Option<String>) -> Result<Item> {
        // Revalidate both links before handing them back to the client.
        let mut item = super::parse_row(
            &serde_json::json!({
                "type":"video", "url":entry.path, "title":entry.title,
                "art":{"poster":entry.poster}
            }),
            self.client,
        )
        .filter(|i| i.path.is_some())
        .ok_or(Error::Profile)?;
        item.summary = entry.summary;
        item.labels = entry.labels;
        // A sparse show can carry just a local cover key. Prefer that
        // saved show cover to a catalog match on the episode route.
        if let Some(key) = entry.poster_key {
            item.cached_poster_key = Some(ArtworkKey::from_bytes(key));
        }
        if show.is_some() {
            item.kind = ItemKind::Episode(entry.progress.episode);
        }
        item.more_episodes = entry.progress.more_episodes;
        item.progress = Some(entry.progress);
        item.show_key = show;
        item.later = true;
        item.temporary_art = true;

        Ok(item)
    }
}
