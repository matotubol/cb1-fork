//! Only a requested shelf (or its immediate preview) may follow menu links.
//! The client owns the account-scoped 100-title snapshots and their lifetimes.
use super::Tab;
use crate::{Client, Error, Item, Result, SearchKind, Shelf};

#[derive(PartialEq, Eq)]
pub(super) enum Row {
    Search,
    Continue(SearchKind),
    Online(Shelf),
    Library(usize, String),
}

impl Row {
    pub fn all(client: &Client, tab: Tab) -> Result<Vec<Self>> {
        use Shelf::*;
        let (kind, slots) = match tab {
            Tab::Search => return Ok(vec![Self::Search]),
            Tab::Movies => (
                SearchKind::Movies,
                [NewMovies, PopularMovies, TrendingMovies],
            ),
            Tab::Series => (
                SearchKind::Series,
                [NewSeries, PopularSeries, TrendingSeries],
            ),
            Tab::Library => {
                return Ok(client
                    .library()?
                    .names()
                    .enumerate()
                    .map(|(index, name)| Self::Library(index, name.into()))
                    .collect());
            }
        };
        let mut rows = Vec::new();
        if client.has_progress(kind)? {
            rows.push(Self::Continue(kind));
        }
        rows.extend(slots.map(Self::Online));
        Ok(rows)
    }

    pub fn title(&self) -> &str {
        match self {
            Self::Search => "Hľadať",
            Self::Continue(_) => "Pokračovať v sledovaní",
            Self::Library(_, name) => name,
            Self::Online(shelf) => match shelf {
                Shelf::NewMovies => "Nové filmy",
                Shelf::PopularMovies => "Obľúbené filmy",
                Shelf::TrendingMovies => "Filmy v kurze",
                Shelf::NewSeries => "Nové seriály",
                Shelf::PopularSeries => "Obľúbené seriály",
                Shelf::TrendingSeries => "Seriály v kurze",
            },
        }
    }

    pub fn load(&self, client: &mut Client) -> Result<Page> {
        let mut page =
            Page { heading: self.title().into(), ..Page::default() };
        match self {
            Self::Search => (),
            Self::Continue(kind) => {
                page.items = client.continue_watching(*kind)?
            }
            Self::Library(index, _) => {
                page.items = client.library()?.items(*index)?
            }
            Self::Online(shelf) => {
                if let Some((items, stale)) = client.cached_shelf(*shelf)? {
                    page.items = items;
                    page.stale = stale;
                } else {
                    page.items = request(client, *shelf)?;
                }
            }
        }
        Ok(page)
    }
}

#[derive(Default)]
pub(super) struct Page {
    pub heading: String,
    pub items: Vec<Item>,
    pub selected: usize,
    pub stale: bool,
    pub show: Option<Item>,
    pub seasons: Vec<Item>,
    pub season: usize,
}

// As in VideoEngine's request_shelf, preserve provider query filters and
// prefer its route over translated aliases. Never synthesize a folder URL.
pub(super) fn request(client: &mut Client, slot: Shelf) -> Result<Vec<Item>> {
    use Shelf::*;
    let series = matches!(slot, NewSeries | PopularSeries | TrendingSeries);
    let (route, aliases): (&str, &[&str]) = match slot {
        NewMovies | NewSeries => (
            "latest",
            &[
                "new",
                "new movies",
                "new series",
                "new tv shows",
                "novinky",
                "nové",
                "nové filmy",
                "nové seriály",
            ],
        ),
        PopularMovies | PopularSeries => (
            "popular",
            &[
                "popular",
                "popular movies",
                "popular series",
                "popular tv shows",
                "populární",
                "populárne",
                "oblíbené",
                "obľúbené",
            ],
        ),
        TrendingMovies | TrendingSeries => (
            "trending",
            &[
                "trending",
                "trending movies",
                "trending series",
                "trending tv shows",
                "trendy",
                "trendy filmy",
                "trendy seriály",
            ],
        ),
    };
    let root = client.home()?;
    let section = root
        .iter()
        .find(|i| {
            i.is_folder()
                && !i.is_next()
                && if series {
                    i.is_collection("FSeries")
                        || i.is_collection("FTVShows")
                        || matches!(
                            i.title().to_lowercase().as_str(),
                            "series" | "tv shows" | "seriály"
                        )
                } else {
                    i.is_collection("FMovies")
                        || matches!(
                            i.title().to_lowercase().as_str(),
                            "movies" | "filmy"
                        )
                }
        })
        .ok_or(Error::Response)?;
    let folders = client.enter(section)?;
    let folder = folders
        .iter()
        .find(|i| i.is_collection(route))
        .or_else(|| {
            folders.iter().find(|i| {
                i.is_folder()
                    && !i.is_next()
                    && aliases.contains(&i.title().to_lowercase().as_str())
            })
        })
        .ok_or(Error::Response)?;
    client.enter_shelf(slot, folder)
}
