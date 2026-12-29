#![doc = include_str!("../README.md")]

use std::{fmt, fs::File, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::Value;

mod artwork;
mod auth;
mod cache;
mod catalog;
mod handoff;
mod http;
mod kodi;
mod menu;
mod migration;
mod posters;
mod profiles;
mod storage;
mod streams;

pub use artwork::{Artwork, ArtworkKey, Shelf};
pub use auth::Subscription;
pub use cache::Listing;
pub use kodi::serve;
pub use menu::{History, Item, Library, MovieLabels, Progress};
pub use profiles::Profile;
pub use streams::{EpisodeCues, Playback, Stream, StreamLabels};

const VERSION: &str = "2.6.10.3+k19";
const BASE: &str = "https://stream-cinema.online/kodi";

/// Separate quick searches offered by the add-on's home menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchKind {
    /// Find movies.
    Movies,
    /// Find shows, whose folders lead to seasons and episodes.
    Series,
}

/// Errors never include the request, account identifiers or server text.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    /// Profile access failed.
    #[error("Check the Stream Cinema profile, JSON and write permissions")]
    Profile,
    /// Another browser owns the profile.
    #[error("Stream Cinema is already open for this profile")]
    Busy,
    /// Credentials have not been set.
    #[error("Enter your Kra.sk username and password")]
    Credentials,
    /// Profile names are local and unique within an account.
    #[error("Choose a unique profile name from 1 to 24 characters")]
    ProfileName,
    /// Collection names are unique within a viewer's library.
    #[error("Choose a unique collection name from 1 to 32 characters")]
    CollectionName,
    /// Another device edited the list after it was displayed.
    #[error("Library changed. Reopen it and try again.")]
    LibraryChanged,
    /// Missing Kodi build information.
    #[error(
        "Set kodi_user_agent in settings.json to Kodi's getUserAgent() value"
    )]
    Agent,
    /// The provider rejected the login or session.
    #[error("Kra sign-in failed. Check your username and password")]
    Login,
    /// No active subscription.
    #[error("No active subscription. Renew at kra.sk")]
    Inactive,
    /// The backup file could not be verified.
    #[error("Cannot read sc.json on Kra. Check your Stream Cinema setup")]
    Backup,
    /// The service did not approve access.
    #[error("Check Stream Cinema access and token approval")]
    Access,
    /// No eligible original sources were supplied.
    #[error("No supported original stream is available for this title")]
    NoStream,
    /// The local provider helper has not been configured or is unavailable.
    #[error("SC Helper could not open this stream. Check the local service")]
    Helper,
    /// Invalid or unsupported menu action.
    #[error("Only Stream Cinema folders and pages can be opened")]
    Unsupported,
    /// Temporary network failure.
    #[error("Connection failed. Try again later")]
    Network,
    /// Non-success HTTP response.
    #[error("Service returned HTTP {0}")]
    Status(u16),
    /// Server response could not be used.
    #[error("Unexpected service response")]
    Response,
    /// Wait before another network operation.
    #[error("Please wait {0} seconds before trying again")]
    Wait(u64),
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    username: String,
    password: String,
    kodi_user_agent: String,
    requests_version: String,
    lang: String,
    skin: String,
    old_menu: bool,
    create_backup: bool,
    helper_port: Option<u16>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            username: String::new(),
            password: String::new(),
            kodi_user_agent: String::new(),
            requests_version: "2.25.1".into(),
            lang: "sk".into(),
            skin: "skin.estuary".into(),
            old_menu: true,
            create_backup: false,
            helper_port: None,
        }
    }
}

/// Menu filters. Explicit DV and HDR parameters on a link take precedence.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Filters {
    /// Include Dolby Vision titles.
    pub dolby_vision: bool,
    /// Include HDR titles.
    pub hdr: bool,
}

impl Default for Filters {
    fn default() -> Self {
        Self { dolby_vision: true, hdr: true }
    }
}

/// One blocking browser for a private profile directory.
pub struct Client {
    _lock: File,
    db: cache::Database,
    catalog: catalog::Catalog,
    posters: posters::Posters,
    settings: Settings,
    filters: Filters,
    state: auth::State,
    viewer: Option<Profile>,
    default_collection: &'static str,
    saved_titles: std::cell::RefCell<Option<menu::SavedTitles>>,
    account: Option<Subscription>,
    static_menu: Value,
    transport: Box<dyn http::Transport>,
    blocked_until: u64,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
}

impl Client {
    /// Open a profile without contacting either service. Missing settings
    /// allow offline browsing of an existing static menu.
    pub fn open(dir: &Path) -> Result<Self> {
        Self::open_with_defaults(dir, b"{}")
    }

    /// Use a private JSON profile when there is no settings.json on disk.
    /// Never copy supplied credentials into the storage directory.
    pub fn open_with_defaults(dir: &Path, defaults: &[u8]) -> Result<Self> {
        Self::open_with_storage(
            dir,
            &dir.join("public/stream_cinema"),
            defaults,
        )
    }

    /// Use a separate local media directory shared across private profiles.
    /// Only catalog metadata and poster files belong in this directory.
    pub fn open_with_storage(
        dir: &Path,
        public: &Path,
        defaults: &[u8],
    ) -> Result<Self> {
        Self::open_client(dir, public, Some(defaults), None)
    }

    /// Open the TV client. Legacy credentials can identify an existing
    /// session locally. Only an explicit sign-in can start a new one.
    pub fn open_tv(dir: &Path, public: &Path) -> Result<Self> {
        Self::open_client(dir, public, None, None)
    }

    fn open_client(
        dir: &Path,
        public: &Path,
        defaults: Option<&[u8]>,
        legacy: Option<&Path>,
    ) -> Result<Self> {
        std::fs::create_dir_all(dir).map_err(|_| Error::Profile)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("browser.lock"))
            .map_err(|_| Error::Profile)?;
        lock.try_lock().map_err(|_| Error::Busy)?;
        let mut settings: Settings =
            match cache::read(&dir.join("settings.json"))? {
                Some(settings) => settings,
                None => serde_json::from_slice(defaults.unwrap_or(b"{}"))
                    .map_err(|_| Error::Profile)?,
            };
        let tv = defaults.is_none();
        if tv {
            migration::prepare(dir, legacy)?;
        }
        let db = cache::Database::open(dir)?;
        let filters = if tv {
            db.start_profile_history()?;
            if settings.kodi_user_agent.is_empty() {
                settings.kodi_user_agent =
                    "Kodi/22.0 (VideoEngine) App_Bitness/64".into();
            }
            Filters::default()
        } else {
            db.load("filters")?.unwrap_or_default()
        };
        let file =
            if settings.old_menu { "menu.1.json" } else { "menu.0.json" };
        let static_menu = cache::read(&dir.join(file))?.unwrap_or_default();
        let state = auth::State::load(&db, &settings, tv)?;
        if let Some(name) = &state.tv_user {
            settings.password = String::new();
            settings.username.clone_from(name);
        }
        let blocked_until = db.load("wait")?.unwrap_or(0);
        let client = Self {
            _lock: lock,
            db,
            catalog: catalog::Catalog::open(public)?,
            posters: posters::Posters::open(public)?,
            settings,
            filters,
            state,
            viewer: None,
            default_collection: "Watch later",
            saved_titles: Default::default(),
            account: None,
            static_menu,
            transport: Box::new(http::Https),
            blocked_until,
        };
        client.migrate_covers()?;
        client.catalog.import_shelves(&client)?;
        Ok(client)
    }

    /// Whether a session or explicit credentials are available.
    pub fn configured(&self) -> bool {
        !self.settings.username.trim().is_empty()
            && (self.signed_in() || !self.settings.password.is_empty())
    }

    /// True if the current credentials have an accepted local session.
    /// The home screen must never initiate a password login on boot.
    pub fn signed_in(&self) -> bool {
        !self.state.session.is_empty()
            && !self.needs_sign_in()
            && self.state.tv_user.as_deref() != Some("")
    }

    /// Submit one confirmed search. Blank input never starts authentication.
    /// Repeated searches reuse the API response for its declared lifetime.
    pub fn search(
        &mut self,
        kind: SearchKind,
        query: &str,
    ) -> Result<Vec<Item>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        // StreamCinema._perform_search uses the same ID in the path and
        // query. Encode user input before Sc.prepare merges the defaults.
        let id = match kind {
            SearchKind::Movies => "search-movies",
            SearchKind::Series => "search-series",
        };
        let params = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("id", id)
            .append_pair("search", query)
            .finish();
        let path = format!("/Search/{id}?{params}");
        // Kodi calls Sc.get directly, without the prepared menu window.
        let data = self.fetch_page(&path, false, true)?;
        if data["system"].get("msgERROR").is_some() {
            return Err(Error::Response);
        }
        self.temporary_items(&data)
    }

    fn temporary_items(&self, data: &Value) -> Result<Vec<Item>> {
        self.catalog.ingest(data, self)?;
        let mut rows = menu::parse(data, self)?;
        for row in &mut rows {
            row.later = true;
            row.temporary_art = true;
        }
        Ok(rows)
    }

    /// Keep a category's navigation response in memory. Its media entries
    /// and downloaded posters are reusable just like those on the home rows.
    pub fn collection(&mut self, item: &Item) -> Result<Vec<Item>> {
        let mut folder = item.clone();
        folder.later = true;
        folder.temporary_art = true;
        self.enter(&folder)
    }

    /// Current browsing preferences.
    pub fn filters(&self) -> Filters {
        self.filters
    }

    /// Persist the filters locally. Does not refresh any page.
    pub fn set_filters(&mut self, filters: Filters) -> Result<()> {
        self.db.save("filters", &filters)?;
        self.filters = filters;
        Ok(())
    }

    /// Browse the root on explicit user action.
    pub fn home(&mut self) -> Result<Vec<Item>> {
        self.browse("/")
    }

    /// Follow one directory or pagination link on explicit user action.
    pub fn enter(&mut self, item: &Item) -> Result<Vec<Item>> {
        if !item.is_folder() {
            return Err(Error::Unsupported);
        }
        let path = item.path.as_deref().ok_or(Error::Unsupported)?;
        if item.is_next() {
            // The navigation page itself stays on the stack. Its titles
            // and any covers the viewer encounters outlive that page.
            let data = if !self.static_menu[path].is_null() {
                self.static_menu[path].clone()
            } else if self.configured() {
                self.request_api(&self.prepare(path, &[])?, false)?
            } else {
                return Err(Error::Credentials);
            };
            return self.temporary_items(&data);
        }
        if item.later {
            let data = self.fetch_page(path, true, true)?;
            return self.temporary_items(&data);
        }
        self.browse(path)
    }

    /// Open a show's season list or a season's episodes. A manual refresh
    /// bypasses the short reuse window, including for previously opened pages.
    pub fn series_list(
        &mut self,
        folder: &Item,
        refresh: bool,
    ) -> Result<Listing<Item>> {
        if !folder.is_folder() {
            return Err(Error::Unsupported);
        }
        if folder.is_next() {
            return self.enter(folder).map(Listing::current);
        }
        let path = folder.path.as_deref().ok_or(Error::Unsupported)?;
        self.listing(path, true, folder.later, refresh, |client, data| {
            if folder.later {
                return client.temporary_items(data);
            }
            client.catalog.ingest(data, client)?;
            menu::parse(data, client)
        })
    }
}

#[cfg(test)]
mod tests;
