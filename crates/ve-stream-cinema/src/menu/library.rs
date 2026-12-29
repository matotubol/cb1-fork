//! Ordered private bookmarks, independent of expiring provider shelves.
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};

use super::{Item, ItemKind, MovieLabels};
use crate::{ArtworkKey, Client, Error, Profile, Result};

// Only menu routes and display metadata belong here. Never persist a
// stream choice, playback URL, session or checkpoint with a bookmark.
#[derive(Serialize, Deserialize)]
struct Bookmark {
    path: String,
    series: bool,
    title: String,
    summary: String,
    labels: MovieLabels,
    poster: Option<String>,
    poster_key: Option<[u8; 32]>,
}

#[derive(Serialize, Deserialize)]
struct Collection {
    name: String,
    titles: Vec<Bookmark>,
}

#[derive(Serialize, Deserialize)]
struct Data {
    revision: u64,
    rows: Vec<Collection>,
}

// Keep only the menu paths for one viewer, never another copy of the
// library's full text and artwork metadata per shelf or paired phone.
pub(crate) struct SavedTitles {
    key: String,
    paths: std::collections::HashSet<String>,
}

fn library_key(owner: &[u8]) -> String {
    format!("library/{}", URL_SAFE_NO_PAD.encode(owner))
}

pub(super) fn saved(
    client: &Client,
    owner: &[u8],
    items: &[Item],
) -> Result<Vec<bool>> {
    let key = library_key(owner);
    let mut slot = client.saved_titles.borrow_mut();
    if slot.as_ref().is_none_or(|s| s.key != key) {
        let data: Option<Data> = client.db.load(&key)?;
        let paths = data
            .into_iter()
            .flat_map(|d| d.rows)
            .flat_map(|r| r.titles)
            .map(|b| b.path)
            .collect();
        *slot = Some(SavedTitles { key, paths });
    }
    let saved = slot.as_ref().expect("populated this viewer's index above");
    Ok(items
        .iter()
        .map(|item| {
            item.show_key
                .as_ref()
                .or(item.path.as_ref())
                .is_some_and(|p| saved.paths.contains(p))
        })
        .collect())
}

/// One viewer's ordered collections. Edits consume the displayed snapshot.
pub struct Library<'a> {
    client: &'a Client,
    key: String,
    data: Data,
}

impl std::fmt::Debug for Library<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Library")
            .field("rows", &self.data.rows.len())
            .finish_non_exhaustive()
    }
}

fn collection_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 32 || name.chars().any(|c| {
        c.is_control()
            || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }) {
        return Err(Error::CollectionName);
    }
    Ok(name)
}

impl Client {
    /// Set the initial label for an empty library. Saved names never change.
    pub fn set_default_collection(
        &mut self,
        name: &'static str,
    ) -> Result<()> {
        self.default_collection = collection_name(name)?;
        Ok(())
    }

    /// The phone may have chosen a different viewer from the TV.
    pub fn library_for(&self, viewer: &Profile) -> Result<Library<'_>> {
        if !self.profiles()?.contains(viewer) {
            return Err(Error::Login);
        }
        let key = library_key(&viewer.owner);
        let data = self.db.load(&key)?.unwrap_or_else(|| Data {
            revision: 0,
            rows: vec![Collection {
                name: self.default_collection.into(),
                titles: Vec::new(),
            }],
        });
        Ok(Library { client: self, key, data })
    }

    /// The TV library is unavailable at the profile picker.
    pub fn library(&self) -> Result<Library<'_>> {
        self.library_for(self.profile().ok_or(Error::Login)?)
    }
}

impl Item {
    /// Only titles and resume cards can be saved, never seasons or Next.
    pub fn can_bookmark(&self) -> bool {
        if let Some(key) = &self.show_key {
            return super::directory(key);
        }
        self.path.is_some()
            && matches!(
                self.kind,
                ItemKind::Movie | ItemKind::Show | ItemKind::Folder
            )
    }

    // A resume card for an episode saves the whole show.
    fn bookmark(&self) -> Option<Item> {
        if self.show_key.is_some() {
            return self.show_folder();
        }
        if !self.can_bookmark() {
            return None;
        }
        let mut item = self.clone();
        item.progress = None;
        Some(item)
    }
}

impl Library<'_> {
    /// Row and title indices only apply to this revision.
    pub fn revision(&self) -> u64 {
        self.data.revision
    }

    /// Collection names in display order.
    pub fn names(&self) -> impl ExactSizeIterator<Item = &str> {
        self.data.rows.iter().map(|row| row.name.as_str())
    }

    /// Revalidate the stored routes just like a fresh provider listing.
    pub fn items(&self, row: usize) -> Result<Vec<Item>> {
        let collection =
            self.data.rows.get(row).ok_or(Error::LibraryChanged)?;
        collection.titles.iter().map(|b| {
            let mut item = super::source_row(&serde_json::json!({
                "type": if b.series { "dir" } else { "video" },
                "url": b.path, "title": b.title, "art": {"poster": b.poster}
            }), self.client).filter(|i| i.path.is_some()).ok_or(Error::Profile)?;
            item.summary.clone_from(&b.summary);
            item.labels.clone_from(&b.labels);
            item.cached_poster_key = b.poster_key.map(ArtworkKey::from_bytes);
            item.temporary_art = true;
            item.later = true;
            Ok(item)
        }).collect()
    }

    /// The collections containing a title, in display order.
    pub fn membership(&self, item: &Item) -> Result<Vec<bool>> {
        let item = item.bookmark().ok_or(Error::Unsupported)?;
        Ok(self
            .data
            .rows
            .iter()
            .map(|r| {
                r.titles.iter().any(|b| Some(&b.path) == item.path.as_ref())
            })
            .collect())
    }

    fn save(mut self) -> Result<()> {
        // The worker serializes writes, but multiple phones can hold old
        // indices. Never let a stale drop overwrite a newer collection.
        // A conflict check needs no second copy of every poster and plot.
        #[derive(Deserialize)]
        struct Version {
            revision: u64,
        }
        let current: Option<Version> = self.client.db.load(&self.key)?;
        if current.map_or(0, |d| d.revision) != self.revision() {
            return Err(Error::LibraryChanged);
        }
        self.data.revision =
            self.revision().checked_add(1).ok_or(Error::Profile)?;
        self.client.db.save(&self.key, &self.data)?;
        self.client.saved_titles.replace(None);
        Ok(())
    }

    /// Create a collection at the top or rename one in place.
    pub fn name(mut self, row: Option<usize>, name: &str) -> Result<()> {
        self.set_name(row, name)?;
        self.save()
    }

    /// Create a folder from the picker and save its first title atomically.
    pub fn create_with(mut self, name: &str, item: &Item) -> Result<()> {
        self.set_name(None, name)?;
        self.toggle(0, item)
    }

    fn set_name(&mut self, row: Option<usize>, name: &str) -> Result<()> {
        let name = collection_name(name)?;
        if self.names().enumerate().any(|(i, n)| {
            Some(i) != row && n.to_lowercase() == name.to_lowercase()
        }) {
            return Err(Error::CollectionName);
        }
        match row {
            Some(i) => self.row(i)?.name = name.into(),
            None => self
                .data
                .rows
                .insert(0, Collection { name: name.into(), titles: vec![] }),
        }
        Ok(())
    }

    fn row(&mut self, i: usize) -> Result<&mut Collection> {
        self.data.rows.get_mut(i).ok_or(Error::LibraryChanged)
    }

    /// Keep a quick-save destination even after deleting the last row.
    pub fn delete(mut self, row: usize) -> Result<()> {
        self.row(row)?;
        self.data.rows.remove(row);
        if self.data.rows.is_empty() {
            self.data.rows.push(Collection {
                name: self.client.default_collection.into(),
                titles: vec![],
            });
        }
        self.save()
    }

    /// Reorder rows, or titles within one row.
    pub fn reorder(
        mut self,
        row: Option<usize>,
        from: usize,
        to: usize,
    ) -> Result<()> {
        fn shift<T>(
            values: &mut Vec<T>,
            from: usize,
            to: usize,
        ) -> Result<()> {
            if from >= values.len() || to >= values.len() {
                return Err(Error::LibraryChanged);
            }
            let entry = values.remove(from);
            values.insert(to, entry);
            Ok(())
        }
        if let Some(i) = row {
            shift(&mut self.row(i)?.titles, from, to)?;
        } else {
            shift(&mut self.data.rows, from, to)?;
        }
        self.save()
    }

    /// Add or remove a single membership. Other rows and history stay intact.
    pub fn toggle(mut self, row: usize, item: &Item) -> Result<()> {
        let item = item.bookmark().ok_or(Error::Unsupported)?;
        let series = item.is_folder();
        let path = item.path.ok_or(Error::Unsupported)?;
        let titles = &mut self.row(row)?.titles;
        if let Some(i) = titles.iter().position(|b| b.path == path) {
            titles.remove(i);
        } else {
            titles.push(Bookmark {
                path,
                series,
                title: item.title,
                summary: item.summary,
                labels: item.labels,
                poster: item.poster,
                poster_key: item.cached_poster_key.map(ArtworkKey::bytes),
            });
        }
        self.save()
    }
}
