//! All provider links live in the worker. Kodi sends only indices into
//! the displayed page. A failed open never discards the parent page.
mod bookmarks;
mod series;

use super::{
    Command, Tab, cards,
    shelves::{self, Page, Row},
};
use crate::{
    Client, Error, Item, Result, SearchKind, Stream, handoff::Handoff,
};
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct Browser {
    tab: Option<Tab>,
    search: Search,
    rows: Vec<Row>,
    row: usize,
    pages: Vec<Page>,
    preview: Vec<Item>,
    choices: Option<Choices>,
    playing: Option<(SearchKind, Item)>,
    handoff: Handoff,
}

#[derive(Default)]
struct Search {
    query: String,
    series: bool,
    // Move the result page here while another tab is active.
    parked: Option<Page>,
}

struct Choices {
    heading: String,
    item: Item,
    sources: Vec<Stream>,
    selected: usize,
}

impl Browser {
    pub fn apply(
        &mut self,
        c: &mut Client,
        cmd: Command,
    ) -> Result<Option<Value>> {
        match cmd {
            Command::Load { tab, row, refresh } => {
                self.load(c, tab, row, refresh)?
            }
            Command::Search { query, series } => {
                if self.tab != Some(Tab::Search) {
                    self.load(c, Tab::Search, 0, false)?;
                }
                self.search(c, query.trim(), series)?
            }
            Command::Collections { key } => {
                return self.collections(c, &key).map(Some);
            }
            Command::Bookmark { key, revision, index, name } => {
                self.bookmark(c, &key, revision, index, name.as_deref())?
            }
            Command::Current => self.update_history(c)?,
            Command::Preview => {
                let items = self.preview(c);
                match items {
                    Ok(items) => return Ok(Some(json!({"items":items}))),
                    Err(e) if !c.ready() || e == Error::Inactive => {
                        return Err(e);
                    }
                    Err(_) => return Ok(Some(json!({"items":[]}))),
                }
            }
            Command::Poster { index, preview, wash } => {
                let item = if preview {
                    self.preview.get(index)
                } else {
                    self.pages.last().and_then(|page| page.items.get(index))
                };
                // A failed poster leaves just its placeholder. The client's
                // persisted retry deadline also applies to background work.
                let art = item
                    .and_then(|item| cards::artwork(c, item, wash).ok())
                    .unwrap_or_else(|| json!({}));
                return Ok(Some(art));
            }
            Command::ShowPoster => {
                let art = self
                    .pages
                    .last()
                    .and_then(|page| page.show.as_ref())
                    .and_then(|item| cards::artwork(c, item, true).ok())
                    .unwrap_or_else(|| json!({}));
                return Ok(Some(art));
            }
            Command::Season { index } => self.switch_season(c, index)?,
            Command::Open { index } => self.open(c, index)?,
            Command::Refresh { index } => self.refresh(c, index)?,
            Command::Back => {
                if self.choices.take().is_none() && self.pages.len() > 1 {
                    self.pages.pop();
                }
            }
            Command::Play { index } => return self.play(c, index).map(Some),
            Command::Progress { position, duration, ended, stop } => {
                let saved = self.save(c, position, duration, ended);
                if stop || ended {
                    self.handoff.stop();
                    self.playing = None;
                }
                saved?;
                return Ok(Some(json!({})));
            }
            _ => return Err(Error::Unsupported),
        }
        Ok(None)
    }

    pub fn view(&self, c: &Client, viewer: &str) -> Result<Value> {
        if let Some(choices) = &self.choices {
            let sources: Vec<_> =
                choices.sources.iter().map(cards::source).collect();
            return Ok(json!({
                "screen": "sources", "heading": choices.heading,
                "items": sources, "selected": choices.selected,
            }));
        }
        let Some(page) = self.pages.last() else {
            return Ok(json!({"screen":"catalog","viewer":viewer}));
        };
        let mut view = json!({
            "screen": "catalog", "viewer": viewer, "row": self.row,
            "nested": self.pages.len() > 1, "stale": page.stale,
            "rows": self.rows.iter().map(Row::title).collect::<Vec<_>>(),
            "heading": page.heading, "selected": page.selected,
            "items": cards::cards(c, &page.items, page.show.as_ref())?,
        });
        if self.tab == Some(Tab::Search) {
            view["query"] = json!(self.search.query);
            view["series"] = json!(self.search.series);
            view["recent"] = json!(c.history()?.recent_searches()?);
        }
        if self.tab == Some(Tab::Library) {
            view["collection"] = json!(self.rows[self.row].title());
            view["collectionCount"] = json!(self.pages[0].items.len());
        }
        page.describe_series(c, &mut view)?;
        Ok(view)
    }

    fn is_series(&self) -> bool {
        self.tab == Some(Tab::Series)
            || (self.tab == Some(Tab::Search) && self.search.series)
    }

    fn search(
        &mut self,
        c: &mut Client,
        query: &str,
        series: bool,
    ) -> Result<()> {
        if self.choices.is_some() || query.chars().count() > 100 {
            return Err(Error::Unsupported);
        }
        let (kind, label) = if series {
            (SearchKind::Series, "Seriály")
        } else {
            (SearchKind::Movies, "Filmy")
        };
        // Only a successful explicit submission updates private history
        // and replaces the previous query, including all its Next pages.
        let items = c.search(kind, query)?;
        let heading = if query.is_empty() {
            Row::Search.title().to_owned()
        } else {
            c.history()?.remember_search(query)?;
            format!("{label} · {query}")
        };
        self.search.query = query.to_owned();
        self.search.series = series;
        self.pages = vec![Page { heading, items, ..Page::default() }];
        Ok(())
    }

    fn load(
        &mut self,
        c: &mut Client,
        tab: Tab,
        row: usize,
        refresh: bool,
    ) -> Result<()> {
        let rows = Row::all(c, tab)?;
        let row = row.min(rows.len().saturating_sub(1));
        let target = rows.get(row).ok_or(Error::LibraryChanged)?;
        let same =
            self.tab == Some(tab) && self.rows.get(self.row) == Some(target);
        if self.tab == Some(Tab::Search) && tab != Tab::Search {
            self.search.parked = self.pages.drain(..).next();
        }
        if !same {
            self.pages = vec![Page {
                heading: target.title().into(),
                ..Page::default()
            }];
        }
        self.pages.truncate(1);
        self.preview.clear();
        self.choices = None;
        self.tab = Some(tab);
        self.row = row;
        self.rows = rows;
        if tab == Tab::Search {
            if let Some(page) = self.search.parked.take() {
                self.pages[0] = page;
            }
            if refresh {
                let query = self.search.query.clone();
                self.search(c, &query, self.search.series)?;
            }
            return Ok(());
        }
        // Keep the stale page visible if a later refresh fails.
        self.pages[0] = self.rows[row].load(c)?;
        if refresh
            && self.pages[0].stale
            && let Row::Online(shelf) = self.rows[row]
        {
            self.pages[0].items = shelves::request(c, shelf)?;
            self.pages[0].stale = false;
        }
        Ok(())
    }

    fn preview(&mut self, c: &mut Client) -> Result<Value> {
        self.preview.clear();
        if self.pages.len() == 1
            && self.choices.is_none()
            && let Some(row) = self.rows.get(self.row + 1)
        {
            self.preview = row
                .load(c)?
                .items
                .into_iter()
                .filter(|item| !item.is_next())
                .take(6)
                .collect();
        }
        cards::cards(c, &self.preview, None)
    }

    fn open(&mut self, c: &mut Client, index: usize) -> Result<()> {
        if self.choices.is_some() {
            return Err(Error::Unsupported);
        }
        let series = self.is_series() || self.tab == Some(Tab::Library);
        let page = self.pages.last_mut().ok_or(Error::Unsupported)?;
        let item = page.items.get(index).ok_or(Error::Unsupported)?;
        page.selected = index;
        if item.is_folder() {
            let heading = if item.is_next() {
                page.heading.clone()
            } else {
                cards::title(item)
            };
            let list = c.series_list(item, false)?;
            let mut child =
                Page { heading, items: list.rows, ..Page::default() };
            if self.tab == Some(Tab::Movies) {
                child.items.retain(|i| i.is_video() || i.is_next());
            }
            if item.is_next() {
                child.show.clone_from(&page.show);
                child.seasons.clone_from(&page.seasons);
                child.season = page.season;
            } else if series && let Err(error) = child.open_show(c, item) {
                // A missing first season should not block all the others.
                if child.show.is_some() && !child.seasons.is_empty() {
                    self.pages.push(child);
                }
                return Err(error);
            }
            self.pages.push(child);
            if let Some(error) = list.warning {
                return Err(error);
            }
        } else {
            let list = c.stream_list(item, false)?;
            let target = match &page.show {
                Some(show) => item.clone().with_show(show, &page.items),
                None => item.clone(),
            };
            self.choices = Some(Choices {
                heading: cards::title(item),
                item: target,
                sources: list.rows,
                selected: 0,
            });
            if let Some(error) = list.warning {
                return Err(error);
            }
        }
        Ok(())
    }

    fn refresh(&mut self, c: &mut Client, index: usize) -> Result<()> {
        // Never promote a stale stream choice after a successful withdrawal.
        if let Some(choices) = self.choices.as_mut() {
            let selected =
                choices.sources.get(index).ok_or(Error::Unsupported)?;
            choices.selected = index;
            let list = match c.stream_list(&choices.item, true) {
                Err(Error::NoStream) => {
                    self.choices = None;
                    return Err(Error::NoStream);
                }
                result => result?,
            };
            choices.selected = list
                .rows
                .iter()
                .position(|s| s.same_source(selected))
                .unwrap_or_else(|| {
                    index.min(list.rows.len().saturating_sub(1))
                });
            choices.sources = list.rows;
            return list.warning.map_or(Ok(()), Err);
        }
        let (page, parents) =
            self.pages.split_last_mut().ok_or(Error::Unsupported)?;
        let parent = parents.last().ok_or(Error::Unsupported)?;
        let folder =
            parent.items.get(parent.selected).ok_or(Error::Unsupported)?;
        let next_page = folder.is_next();
        let folder = if next_page {
            folder
        } else {
            page.seasons.get(page.season).unwrap_or(folder)
        };
        let list = c.series_list(folder, true)?;
        let mut items = list.rows;
        if self.tab == Some(Tab::Movies) {
            items.retain(|i| i.is_video() || i.is_next());
        }
        page.selected = page
            .items
            .get(index)
            .and_then(|old| items.iter().position(|i| old.same_entry(i)))
            .unwrap_or_else(|| index.min(items.len().saturating_sub(1)));
        if !next_page && let Some(folder) = page.seasons.get_mut(page.season) {
            folder.remember_episode_count(&items);
        }
        page.items = items;
        list.warning.map_or(Ok(()), Err)
    }

    fn play(&mut self, c: &mut Client, index: usize) -> Result<Value> {
        let series = self.is_series();
        let choices = self.choices.as_mut().ok_or(Error::Unsupported)?;
        let stream = choices.sources.get(index).ok_or(Error::Unsupported)?;
        choices.selected = index;
        let item = &choices.item;
        let resume = c
            .history()?
            .resume(item)?
            .filter(|entry| entry.same_entry(item))
            .and_then(|entry| entry.progress())
            .map_or(0, |p| p.position_ms / 1000);
        // This is the only point that resolves a fresh provider descriptor.
        let url = self.handoff.play(c, stream)?;
        let reply = json!({
            "screen": "playback", "url": url,
            "title": choices.heading, "resume": resume,
        });
        // The worker may still receive a final checkpoint after navigation.
        // Bind it to the selected original, independent of the current row.
        let kind = if item.show_folder().is_some() || series {
            SearchKind::Series
        } else {
            SearchKind::Movies
        };
        self.playing = Some((kind, item.clone()));
        self.choices = None;
        Ok(reply)
    }

    fn save(
        &self,
        c: &Client,
        position: i64,
        duration: i64,
        ended: bool,
    ) -> Result<()> {
        let Some((kind, item)) = &self.playing else {
            return Ok(());
        };
        if ended {
            c.save_progress(*kind, item, None)
        } else if position >= 1 && duration > position {
            c.save_progress(
                *kind,
                item,
                Some((
                    position.saturating_mul(1000),
                    duration.saturating_mul(1000),
                )),
            )
        } else {
            Ok(())
        }
    }

    fn update_history(&mut self, c: &mut Client) -> Result<()> {
        // Adding/removing Continue must not shift focus to an unrelated row.
        let tab = self.tab.ok_or(Error::Unsupported)?;
        let rows = Row::all(c, tab)?;
        let current = &self.rows[self.row];
        let Some(pos) = rows.iter().position(|row| row == current) else {
            return self.load(c, tab, 0, false);
        };
        if let Row::Continue(_) = current {
            let page = &mut self.pages[0];
            let fresh = current.load(c)?;
            let selected = page
                .items
                .get(page.selected)
                .and_then(|old| {
                    fresh.items.iter().position(|new| old.same_entry(new))
                })
                .unwrap_or(0);
            *page = Page { selected, ..fresh };
        }
        self.rows = rows;
        self.row = pos;
        Ok(())
    }
}
