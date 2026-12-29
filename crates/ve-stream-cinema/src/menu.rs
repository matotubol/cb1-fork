use std::{collections::BTreeMap, fmt};

use serde_json::Value;
use url::{Url, form_urlencoded};

use crate::{BASE, Client, Error, Result};

mod history;
mod library;
pub use history::{History, Progress};
pub use library::Library;
pub(crate) use library::SavedTitles;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ItemKind {
    Movie,
    Show,
    Season(Option<u32>),
    Episode(Option<(u32, u32)>),
    Folder,
    Next,
}

/// A label and an optional opaque directory link. Video rows are leaves.
#[derive(Clone, PartialEq, Eq)]
pub struct Item {
    title: String,
    summary: String,
    details: String,
    labels: MovieLabels,
    kind: ItemKind,
    episode_count: Option<usize>,
    duration_seconds: Option<u64>,
    progress: Option<Progress>,
    show_key: Option<String>,
    more_episodes: bool,
    pub(super) temporary_art: bool,
    pub(super) poster: Option<String>,
    pub(super) cached_poster_key: Option<crate::ArtworkKey>,
    pub(super) fanart: Option<String>,
    pub(super) later: bool,
    pub(super) path: Option<String>,
}

impl fmt::Debug for Item {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Item")
            .field("folder", &self.is_folder())
            .finish_non_exhaustive()
    }
}

impl Item {
    /// Follow the selected movie or folder across a ranking change.
    pub fn same_entry(&self, other: &Self) -> bool {
        self.path.is_some()
            && self.path == other.path
            && self.is_next() == other.is_next()
    }

    /// Localized display label.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Whether this item opens another menu.
    pub fn is_folder(&self) -> bool {
        self.path.is_some() && !self.is_video()
    }

    /// Whether a menu row has a playable route, before checking streams.
    pub fn is_video(&self) -> bool {
        self.path.is_some()
            && matches!(self.kind, ItemKind::Movie | ItemKind::Episode(_))
    }

    /// Whether this row is the server-provided page link.
    pub fn is_next(&self) -> bool {
        self.kind == ItemKind::Next
    }

    /// Match the last collection path segment independent of label language.
    /// Query parameters and pagination links never select a collection.
    pub fn is_collection(&self, name: &str) -> bool {
        self.is_folder()
            && !self.is_next()
            && !name.is_empty()
            && self.path.as_deref().is_some_and(|path| {
                let route =
                    path.split_once('?').map_or(path, |(route, _)| route);
                route
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .is_some_and(|part| part.eq_ignore_ascii_case(name))
            })
    }

    /// Display-ready runtime, video and audio labels from this page.
    pub fn details(&self) -> &str {
        &self.details
    }

    /// Structured metadata for the selected movie's heading and badges.
    pub fn labels(&self) -> &MovieLabels {
        &self.labels
    }

    /// Season and episode from a playable entry, including specials.
    pub fn episode(&self) -> Option<(u32, u32)> {
        match self.kind {
            ItemKind::Episode(number) => number,
            _ => None,
        }
    }

    /// Season folder number, with zero reserved for specials.
    pub fn season(&self) -> Option<u32> {
        match self.kind {
            ItemKind::Season(number) => number,
            _ => None,
        }
    }

    pub(super) fn is_show(&self) -> bool {
        self.kind == ItemKind::Show
    }

    /// Total advertised for this season or observed in a complete listing.
    pub fn episode_count(&self) -> Option<usize> {
        self.episode_count
    }

    /// Keep a known count on the folder when returning from its episodes.
    /// A page ending in Next cannot establish the size of the season.
    pub fn remember_episode_count(&mut self, episodes: &[Item]) {
        if self.is_folder()
            && !self.is_next()
            && !episodes.is_empty()
            && episodes.iter().all(|i| !i.is_folder())
        {
            self.episode_count = Some(episodes.len());
        }
    }

    /// Runtime from the directory response, without resolving a stream.
    pub fn duration_seconds(&self) -> Option<u64> {
        self.duration_seconds
    }

    /// Plot already included in the directory response.
    pub fn summary(&self) -> &str {
        &self.summary
    }
}

impl Client {
    // Match Sc.prepare: parse_qs drops blanks, defaults replace incoming
    // values except HDR and DV, then sorted pairs use PHP array notation.
    pub(super) fn prepare(
        &self,
        path: &str,
        extra: &[(&str, &str)],
    ) -> Result<String> {
        let (route, query) = path.split_once('?').unwrap_or((path, ""));
        let url = Url::parse(&format!("{BASE}{route}"))
            .map_err(|_| Error::Unsupported)?;
        if !url.path().starts_with("/kodi/") || url.fragment().is_some() {
            return Err(Error::Unsupported);
        }
        let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (k, v) in form_urlencoded::parse(query.as_bytes()) {
            if !v.is_empty() {
                map.entry(k.into_owned()).or_default().push(v.into_owned());
            }
        }
        for (k, v) in [
            ("ver", "2.0"),
            ("uid", self.state.uid.as_str()),
            ("skin", &self.settings.skin),
            ("lang", &self.settings.lang),
            ("pro", "kraska"),
        ] {
            map.insert(k.into(), vec![v.into()]);
        }
        for (k, v) in
            [("HDR", self.filters.hdr), ("DV", self.filters.dolby_vision)]
        {
            map.entry(k.into())
                .or_insert_with(|| vec![u8::from(v).to_string()]);
        }
        if self.settings.old_menu {
            map.insert("old".into(), vec!["1".into()]);
        }
        for &(k, v) in extra {
            map.insert(k.into(), vec![v.into()]);
        }
        let mut pairs = form_urlencoded::Serializer::new(String::new());
        for (mut key, values) in map {
            if values.len() > 1
                || matches!(key.as_str(), "co" | "ca" | "ge" | "mu")
            {
                key.push_str("[]");
            }
            for value in values {
                pairs.append_pair(&key, &value);
            }
        }
        // Python quote_plus and form_urlencoded differ on these two bytes.
        let query = pairs.finish().replace("%7E", "~").replace('*', "%2A");
        Ok(format!("{url}?{query}"))
    }

    fn visible(&self, v: &Value) -> bool {
        if v.is_null() || v == true || v == "true" {
            return true;
        }
        let Some((setting, expected)) = v
            .as_str()
            .and_then(|s| s.strip_prefix("sc://config("))
            .and_then(|s| s.strip_suffix(')'))
            .and_then(|s| s.split_once(','))
        else {
            return false;
        };
        match setting {
            "kraska.user" | "kraska.pass" | "kraska.token" => matches!(
                (expected, self.configured()),
                ("notempty", true) | ("empty", false)
            ),
            "plugin.show.old.menu" => {
                self.settings.old_menu.to_string() == expected
            }
            "stream.exclude.dolbyvision" => {
                (!self.filters.dolby_vision).to_string() == expected
            }
            "stream.exclude.hdr" => {
                (!self.filters.hdr).to_string() == expected
            }
            _ => false,
        }
    }
}

pub(super) fn directory(path: &str) -> bool {
    let route = path.split('?').next().unwrap_or_default();
    let first =
        route.trim_start_matches('/').split('/').next().unwrap_or_default();
    path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains(['#', '\\'])
        && !route.contains('%')
        && !route.split('/').any(|s| matches!(s, "." | ".."))
        && !matches!(
            first.to_ascii_lowercase().as_str(),
            "auth" | "play" | "ip"
        )
}

pub(super) fn label(title: &str) -> String {
    let mut out = String::new();
    let mut rest = title;
    while let Some((prefix, suffix)) = rest.split_once('[') {
        out.push_str(prefix);
        out.push('[');
        rest = suffix;
        if let Some((tag, tail)) = suffix.split_once(']')
            && (matches!(
                tag,
                "B" | "/B"
                    | "I"
                    | "/I"
                    | "/COLOR"
                    | "UPPERCASE"
                    | "/UPPERCASE"
            ) || tag.starts_with("COLOR "))
        {
            out.pop();
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

/// Display-ready values supplied with a directory item. Absent fields are empty.
#[derive(
    Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
pub struct MovieLabels {
    /// Optional TMDB title ID. Movie and TV identifiers have separate namespaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmdb_id: Option<u32>,
    /// Title without Kodi markup or the appended release tags.
    pub name: String,
    /// Release year, where supplied.
    pub year: String,
    /// Localized genres when included in the directory.
    #[serde(default)]
    pub genres: String,
    /// Audio and subtitle tags from the localized display name.
    pub languages: String,
    /// Running time as hours, minutes, seconds.
    pub runtime: String,
    /// Advertised video encoding.
    pub video: String,
    /// Source picture dimensions.
    pub resolution: String,
    /// Picture aspect ratio.
    pub ratio: String,
    /// Advertised audio codec.
    pub audio: String,
    /// Audio channel layout.
    pub channels: String,
}

fn details(
    row: &Value,
    title: &str,
    clean: &str,
    duration: Option<u64>,
) -> (String, MovieLabels) {
    let mut labels = MovieLabels::default();
    let info = &row["info"];
    let stream = &row["stream_info"];
    let video = &stream["video"];
    let audio = &stream["audio"];
    labels.year = info["year"]
        .as_u64()
        .filter(|y| *y > 0)
        .map(|v| v.to_string())
        .unwrap_or_default();
    let year = format!(" ({})", labels.year);
    let name = clean.strip_suffix(&year).unwrap_or(clean);
    if title.contains(" - [B]")
        && let Some((base, langs)) = name.rsplit_once(" - ")
    {
        labels.name = base.trim().into();
        labels.languages = langs.trim().into();
    } else {
        labels.name = name.into();
    }
    if let Some(seconds) = duration {
        labels.runtime = format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            (seconds / 60) % 60,
            seconds % 60
        );
    }
    if let Some(codec) = video["codec"].as_str() {
        labels.video = match codec {
            "h264" => "H.264".into(),
            "h265" | "hevc" => "HEVC".into(),
            s => s.to_uppercase(),
        };
    }
    if let Some(height) = video["height"].as_u64().filter(|v| *v > 0) {
        labels.resolution = match video["width"].as_u64().filter(|v| *v > 0) {
            Some(width) => format!("{width}×{height}"),
            None => format!("{height}p"),
        };
    }
    if let Some(ratio) = video["ratio"].as_str() {
        labels.ratio = ratio.to_owned();
    }
    if let Some(codec) = audio["codec"].as_str() {
        labels.audio = match codec {
            "eac3" => "Dolby Digital Plus".into(),
            "ac3" => "Dolby Digital".into(),
            "truehd" => "Dolby TrueHD".into(),
            s => s.to_uppercase(),
        };
    }
    if let Some(count) = audio["channels"].as_u64().filter(|v| *v > 0) {
        labels.channels = match count {
            2 => "Stereo".into(),
            6 => "5.1".into(),
            8 => "7.1".into(),
            n => format!("{n} ch"),
        };
    }
    let year = if title.contains(&labels.year) { "" } else { &labels.year };
    let text = [
        year,
        &labels.runtime,
        &labels.video,
        &labels.resolution,
        &labels.ratio,
        &labels.audio,
        &labels.channels,
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join("   ·   ");
    (text, labels)
}

fn number(value: &Value) -> Option<u32> {
    value
        .as_u64()
        .and_then(|v| v.try_into().ok())
        .or_else(|| value.as_str()?.parse().ok())
}

pub(super) fn media_type(row: &Value) -> Option<&str> {
    row["info"]["mediatype"].as_str().or_else(|| row["mediatype"].as_str())
}

fn folder_kind(row: &Value, localized: &Value, path: &str) -> ItemKind {
    // A show can advertise the latest release in season and episode.
    // Older menus omit the media type but still link to /FGet/<show>.
    let media = media_type(row).or_else(|| localized["mediatype"].as_str());
    let route =
        path.split('?').next().unwrap_or_default().trim_end_matches('/');
    let show = route.strip_prefix("/FGet/");
    if matches!(media, Some("tvshow" | "series"))
        || (media != Some("season") && show.is_some_and(|s| !s.contains('/')))
    {
        return ItemKind::Show;
    }
    let number = number(&row["season"])
        .or_else(|| number(&localized["season"]))
        .or_else(|| number(&row["info"]["season"]));
    if number.is_some() || media == Some("season") || show.is_some() {
        ItemKind::Season(number)
    } else {
        ItemKind::Folder
    }
}

pub(super) fn episode(row: &Value) -> Option<(u32, u32)> {
    // On a season folder info.episode is the total, not a playable episode.
    if row["type"] != "video" {
        return None;
    }
    let info = &row["info"];
    let path = row["url"].as_str()?.split('?').next()?;
    let mut parts =
        path.strip_prefix("/Play/")?.trim_end_matches('/').split('/');
    let _show = parts.next()?;
    let season = parts.next().and_then(|s| s.parse().ok());
    let episode = parts.next().and_then(|s| s.parse().ok());
    Some((
        number(&row["season"])
            .or_else(|| number(&info["season"]))
            .or(season)?,
        number(&info["episode"])
            .or_else(|| number(&row["episode"]))
            .or(episode)?,
    ))
}

fn visible_items<'a>(
    data: &'a Value,
    client: &'a Client,
) -> Result<impl Iterator<Item = Item> + 'a> {
    if data.get("error").is_some() {
        return Err(Error::Access);
    }
    let rows = data["menu"].as_array().ok_or(Error::Response)?;
    Ok(rows.iter().filter_map(|row| parse_row(row, client)))
}

// The prepared cache window depends on visibility. Stop before building
// the rest of the menu or looking up its missing metadata in SQLite.
pub(super) fn has_items(data: &Value, client: &Client) -> Result<bool> {
    Ok(visible_items(data, client)?.next().is_some())
}

pub(super) fn parse(data: &Value, client: &Client) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    let mut next = Vec::new();
    for item in visible_items(data, client)? {
        if item.is_next() {
            next.push(item);
        } else {
            items.push(item);
        }
    }
    items.extend(next);
    Ok(items)
}

pub(super) fn parse_row(row: &Value, client: &Client) -> Option<Item> {
    let mut item = source_row(row, client)?;
    // Missing local metadata must not prevent opening a valid server row.
    if (item.title.is_empty()
        || item.summary.is_empty()
        || item.poster.is_none())
        && let Ok(Some(saved)) =
            client.catalog.lookup(row, &item, &client.settings.lang)
    {
        if item.title.is_empty() {
            item.title = saved.title;
            item.labels.name.clone_from(&item.title);
        }
        if item.summary.is_empty() {
            item.summary = saved.plot;
        }
        if item.poster.is_none() {
            item.cached_poster_key = saved.poster;
        }
    }
    if item.title.is_empty() {
        item.title = if let Some((s, e)) = item.episode() {
            format!("S{s:02}E{e:02}")
        } else {
            format!("Season {}", item.season()?)
        };
        item.labels.name.clone_from(&item.title);
    }
    Some(item)
}

// Keep generated titles and older catalog values out of the import path.
pub(super) fn source_row(row: &Value, client: &Client) -> Option<Item> {
    if !client.visible(&row["visible"])
        || row.get("action").is_some()
        || row.get("cmd").is_some()
    {
        return None;
    }
    let info = &row["i18n_info"];
    let localized = info.get(&client.settings.lang).unwrap_or(&info["cs"]);
    let (kind, path) = match row["type"].as_str()? {
        "dir" | "hpdir" | "next" => {
            let path = row["url"].as_str().filter(|s| directory(s))?;
            let kind = if row["type"] == "next" {
                ItemKind::Next
            } else {
                folder_kind(row, localized, path)
            };
            (kind, Some(path.to_owned()))
        }
        "video" => {
            let kind = match episode(row) {
                Some(pair) => ItemKind::Episode(Some(pair)),
                None if media_type(row) == Some("episode") => {
                    ItemKind::Episode(None)
                }
                None => ItemKind::Movie,
            };
            let path = row["url"]
                .as_str()
                .filter(|s| {
                    s.starts_with("/Play/")
                        && !s.contains(['#', '\\'])
                        && !s
                            .split('/')
                            .any(|segment| segment == ".." || segment == ".")
                })
                .map(str::to_owned);
            (kind, path)
        }
        _ => return None,
    };
    let title = [&localized["title"], &row["info"]["title"], &row["title"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|s| !s.trim().is_empty());
    // Stream Cinema's gui/item.py reads info.episode on season folders
    // as a count. Never use an individual video's episode number here.
    let episode_count = if matches!(kind, ItemKind::Season(_)) {
        [&localized["episode"], &row["info"]["episode"]]
            .into_iter()
            .filter_map(number)
            .find(|n| *n > 0)
            .map(|n| n as usize)
    } else {
        None
    };
    let title = match title {
        Some(title) => title,
        None if kind == ItemKind::Next => "Next page",
        None => "",
    };
    let plot = [localized, &row["info"]]
        .into_iter()
        .filter_map(|info| info["plot"].as_str())
        .find(|s| !s.trim().is_empty())
        .unwrap_or_default();
    let artwork = &row["i18n_art"];
    let art = if row["art"].is_object() {
        &row["art"]
    } else {
        artwork.get(&client.settings.lang).unwrap_or(&artwork["cs"])
    };
    let duration_seconds =
        [&row["info"]["duration"], &row["stream_info"]["video"]["duration"]]
            .into_iter()
            .filter_map(number)
            .find(|n| *n > 0)
            .map(u64::from);
    let clean = label(title).trim().to_owned();
    let (details, mut labels) = details(row, title, &clean, duration_seconds);
    if matches!(kind, ItemKind::Movie | ItemKind::Show | ItemKind::Folder) {
        labels.tmdb_id = crate::catalog::tmdb_id(row);
    }
    for info in [localized, &row["info"]] {
        let genre = &info["genre"];
        let values = genre
            .as_array()
            .map_or_else(|| std::slice::from_ref(genre), Vec::as_slice);
        labels.genres = values
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(label)
            .collect::<Vec<_>>()
            .join(" · ");
        if !labels.genres.is_empty() {
            break;
        }
    }
    Some(Item {
        title: clean,
        summary: label(plot.trim()),
        details,
        labels,
        kind,
        episode_count,
        duration_seconds,
        progress: None,
        show_key: None,
        more_episodes: false,
        temporary_art: false,
        cached_poster_key: None,
        // A translation may lack cover art even when the show has a
        // poster in another language. Keep the same trusted image host.
        poster: [
            art,
            &artwork[&client.settings.lang],
            &artwork["cs"],
            &artwork["en"],
        ]
        .into_iter()
        .find_map(|source| crate::artwork::link(&source["poster"])),
        fanart: crate::artwork::link(&art["fanart"]),
        later: false,
        path,
    })
}
