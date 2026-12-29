//! Resolve only the visible page's opaque card key. A split view always
//! bookmarks the entire show, never an individual episode or season.
use super::{
    Browser, Client, Error, Item, Result, Row, Tab, Value, cards, json,
};

impl Browser {
    fn target(&self, c: &Client, key: &str) -> Result<(Option<usize>, &Item)> {
        if self.choices.is_some() {
            return Err(Error::Unsupported);
        }
        let page = self.pages.last().ok_or(Error::Unsupported)?;
        let (index, item) = if let Some(show) = &page.show {
            if cards::key(c, show) != key {
                return Err(Error::LibraryChanged);
            }
            (None, show)
        } else {
            let (index, item) = page
                .items
                .iter()
                .enumerate()
                .find(|(_, item)| cards::key(c, item) == key)
                .ok_or(Error::LibraryChanged)?;
            (Some(index), item)
        };
        if !item.can_bookmark() {
            return Err(Error::Unsupported);
        }
        Ok((index, item))
    }

    pub(super) fn collections(&self, c: &Client, key: &str) -> Result<Value> {
        let (_, item) = self.target(c, key)?;
        let library = c.library()?;
        Ok(json!({
            "screen":"collections", "title":cards::title(item),
            "names":library.names().collect::<Vec<_>>(),
            "revision":library.revision(), "membership":library.membership(item)?,
        }))
    }

    pub(super) fn bookmark(
        &mut self,
        c: &mut Client,
        key: &str,
        revision: u64,
        row: Option<usize>,
        name: Option<&str>,
    ) -> Result<()> {
        let (index, item) = self.target(c, key)?;
        let library = c.library()?;
        if library.revision() != revision {
            return Err(Error::LibraryChanged);
        }
        match (row, name) {
            (Some(i), None) => library.toggle(i, item)?,
            (None, Some(name)) => library.create_with(name, item)?,
            _ => return Err(Error::Unsupported),
        }
        if let Some(index) = index {
            self.pages.last_mut().ok_or(Error::Unsupported)?.selected = index;
        }
        if self.tab == Some(Tab::Library) {
            // New collections are inserted first. Keep the active collection
            // by name and refresh its contents even under the show detail.
            let rows = Row::all(c, Tab::Library)?;
            let title = self.rows[self.row].title();
            let row = rows
                .iter()
                .position(|r| r.title() == title)
                .ok_or(Error::LibraryChanged)?;
            let mut page = rows[row].load(c)?;
            page.selected = page
                .items
                .iter()
                .position(|i| cards::key(c, i) == key)
                .unwrap_or_else(|| {
                    self.pages[0]
                        .selected
                        .min(page.items.len().saturating_sub(1))
                });
            self.rows = rows;
            self.row = row;
            self.pages[0] = page;
            self.preview.clear();
        }
        Ok(())
    }
}
