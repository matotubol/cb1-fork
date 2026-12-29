//! A show and its selected season share a page. Season changes replace
//! the episode list only after a successful request.
use super::{Browser, Client, Error, Item, Page, Result, Value, cards, json};

fn number(folder: &Item) -> Option<u32> {
    folder.season().or_else(|| {
        let (prefix, rest) = folder.title().split_once(' ')?;
        if !prefix.eq_ignore_ascii_case("season") || folder.is_next() {
            return None;
        }
        rest.split_whitespace().next()?.parse().ok()
    })
}

fn title(n: u32) -> String {
    if n == 0 { "Špeciály".into() } else { format!("Séria {n:02}") }
}

fn details(count: Option<usize>) -> String {
    match count {
        Some(1) => "1 epizóda".into(),
        Some(n @ 2..=4) => format!("{n} epizódy"),
        Some(n) => format!("{n} epizód"),
        None => String::new(),
    }
}

impl Browser {
    pub(super) fn switch_season(
        &mut self,
        c: &mut Client,
        index: usize,
    ) -> Result<()> {
        if self.choices.is_some() {
            return Err(Error::Unsupported);
        }
        // Switching from a later page of episodes clears its pagination.
        let depth = self
            .pages
            .iter()
            .position(|p| p.show.is_some())
            .ok_or(Error::Unsupported)?;
        let page = &mut self.pages[depth];
        if index != page.season {
            page.load_season(c, index)?;
        }
        self.pages.truncate(depth + 1);
        Ok(())
    }
}

impl Page {
    pub(super) fn open_show(
        &mut self,
        c: &mut Client,
        show: &Item,
    ) -> Result<()> {
        if self.items.iter().any(|item| item.is_folder() && !item.is_next()) {
            // Collections and mixed listings stay browsable as ordinary pages.
            if !self.items.iter().all(Item::is_folder)
                || self.items.iter().any(Item::is_show)
            {
                return Ok(());
            }
            self.seasons = std::mem::take(&mut self.items);
            let resume = c.history()?.resume(show)?.and_then(|i| i.episode());
            let index = resume
                .and_then(|(season, _)| {
                    self.seasons
                        .iter()
                        .position(|item| number(item) == Some(season))
                })
                .or_else(|| {
                    self.seasons.iter().position(|item| {
                        !item.is_next() && number(item) != Some(0)
                    })
                })
                .unwrap_or(0);
            self.show = Some(show.clone());
            self.season = index;
            self.load_season(c, index)?;
        } else {
            self.selected =
                c.episode_progress(show, &self.items)?.map_or(0, |p| p.0);
            self.show = Some(show.clone());
        }
        Ok(())
    }

    fn load_season(&mut self, c: &mut Client, mut index: usize) -> Result<()> {
        let show = self.show.as_ref().ok_or(Error::Unsupported)?;
        let mut seasons = self.seasons.clone();
        let folder = seasons.get(index).ok_or(Error::Unsupported)?;
        if folder.is_next() {
            let more = c.series_list(folder, false)?;
            if let Some(error) = more.warning {
                return Err(error);
            }
            if !more.rows.iter().all(Item::is_folder) {
                return Err(Error::Response);
            }
            seasons.remove(index);
            index = seasons.len();
            seasons.extend(more.rows);
        }
        let folder = seasons
            .get_mut(index)
            .filter(|i| !i.is_next())
            .ok_or(Error::Response)?;
        let episodes = c.series_list(folder, false)?;
        if let Some(error) = episodes.warning {
            return Err(error);
        }
        let selected =
            c.episode_progress(show, &episodes.rows)?.map_or(0, |p| p.0);
        folder.remember_episode_count(&episodes.rows);
        self.items = episodes.rows;
        self.selected = selected;
        self.seasons = seasons;
        self.season = index;
        Ok(())
    }

    pub(super) fn describe_series(
        &self,
        c: &Client,
        view: &mut Value,
    ) -> Result<()> {
        let Some(show) = &self.show else { return Ok(()) };
        view["screen"] = json!("series");
        view["show"] =
            cards::cards(c, std::slice::from_ref(show), None)?[0].take();
        view["season"] = json!(self.season);
        view["seasons"] = if self.seasons.is_empty() {
            // A show can link directly to episodes without a season folder.
            let mut numbers =
                self.items.iter().filter_map(Item::episode).map(|p| p.0);
            let first = numbers.next().unwrap_or(1);
            let label = if numbers.all(|n| n == first) {
                title(first)
            } else {
                "Epizódy".into()
            };
            let count = self
                .items
                .iter()
                .all(Item::is_video)
                .then_some(self.items.len());
            json!([{"title":label, "details":details(count)}])
        } else {
            self.seasons.iter().map(|item| json!({
                "title":number(item).map_or_else(|| cards::title(item), title),
                "details":details(item.episode_count()),
            })).collect()
        };
        for (index, item) in self.items.iter().enumerate() {
            let row = &mut view["items"][index];
            if item.is_folder() {
                row["name"] = row["title"].clone();
                continue;
            }
            let code = item.episode().map_or_else(
                || format!("E{:02}", index + 1),
                |(s, e)| format!("S{s:02}E{e:02}"),
            );
            let name = item
                .labels()
                .name
                .trim_start_matches(&code)
                .trim_start_matches([' ', '-', '·', ':']);
            row["name"] = if name.is_empty() {
                let n = item.episode().map_or(index + 1, |(_, e)| e as usize);
                json!(format!("Epizóda {n}"))
            } else {
                json!(name)
            };
            row["code"] = json!(code);
            if let Some(seconds) = item.duration_seconds() {
                row["runtime"] =
                    json!(format!("{} min", seconds.div_ceil(60)));
            }
        }
        Ok(())
    }
}
