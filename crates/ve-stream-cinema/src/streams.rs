use std::fmt;

use serde_json::Value;
use ureq::http::Request;
use url::Url;

use crate::{Client, Error, Item, Listing, Result, Subscription, menu};

/// One original Kra source. Only display fields are exposed before selection.
#[derive(Clone)]
pub struct Stream {
    cues: EpisodeCues,
    labels: StreamLabels,
    label: String,
    details: String,
    path: String,
}

/// Display fields of an original source, separate from its private path.
#[derive(Clone, Debug, Default)]
pub struct StreamLabels {
    /// Resolution or quality supplied by the provider.
    pub quality: String,
    /// Video format and dynamic range when supplied.
    pub video: String,
    /// Audio format when supplied.
    pub audio: String,
    /// Advertised size including units.
    pub size: String,
    /// Audio languages in provider order, before display abbreviation.
    pub languages: Vec<String>,
}

impl fmt::Debug for Stream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stream").finish_non_exhaustive()
    }
}

impl Stream {
    /// Match a source across a refreshed list without exposing its route.
    pub fn same_source(&self, other: &Self) -> bool {
        self.path == other.path
    }

    /// Individual fields for the TV stream selector.
    pub fn labels(&self) -> &StreamLabels {
        &self.labels
    }

    /// Language, quality, size and codecs reported by Stream Cinema.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Additional bitrate, audio, release and aspect information.
    pub fn details(&self) -> &str {
        &self.details
    }
}

/// Ephemeral URL for the selected original movie.
pub struct Playback(String, EpisodeCues);

/// Stream Cinema notifications for this particular cut, in milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EpisodeCues {
    /// Inclusive start and exclusive end of the opening sequence.
    pub intro_ms: Option<(i32, i32)>,
    /// Absolute position where the end titles begin.
    pub credits_start_ms: Option<i32>,
}

// Notifications can be JSON decimal seconds or decimal strings. Parse
// the decimal digits directly so a seek cannot round down a millisecond.
fn marker_ms(value: &Value) -> Option<i32> {
    let number;
    let text = match value {
        Value::Number(n) => {
            number = n.to_string();
            &number
        }
        Value::String(s) => s,
        _ => return None,
    };
    let (whole, fraction) = text.split_once('.').unwrap_or((text, "0"));
    if fraction.is_empty()
        || !whole.bytes().chain(fraction.bytes()).all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let ms = fraction
        .bytes()
        .chain(std::iter::repeat(b'0'))
        .take(3)
        .fold(0, |ms, b| ms * 10 + i32::from(b - b'0'));
    whole.parse::<i32>().ok()?.checked_mul(1000)?.checked_add(ms)
}

fn cues(row: &Value) -> EpisodeCues {
    let data = &row["notifications"];
    EpisodeCues {
        intro_ms: marker_ms(&data["skip_start"])
            .zip(marker_ms(&data["skip_end"]))
            .filter(|(start, end)| start < end),
        credits_start_ms: marker_ms(&data["skip_end_titles"])
            .filter(|&n| n > 0),
    }
}

#[test]
fn selected_cut_keeps_decimal_intro_and_absolute_credits() {
    use serde_json::json;
    let marks = cues(&json!({"notifications":{
        "skip_start":253.376,"skip_end":301.069,"skip_end_titles":2688.628
    }}));
    assert_eq!(marks.intro_ms, Some((253_376, 301_069)));
    assert_eq!(marks.credits_start_ms, Some(2_688_628));
    assert_eq!(marker_ms(&json!("0.09")), Some(90));
    assert_eq!(marker_ms(&json!("1.5")), Some(1500));
    for bad in [
        json!(-1),
        json!("-0.5"),
        json!(false),
        json!("4."),
        json!("2147483.648"),
    ] {
        assert_eq!(marker_ms(&bad), None);
    }
}
impl fmt::Debug for Playback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Playback").finish_non_exhaustive()
    }
}

impl Playback {
    /// Markers belong to the selected original, never to the show.
    pub fn cues(&self) -> EpisodeCues {
        self.1
    }

    /// Hand off immediately to the player. Never persist or log this URL.
    pub fn into_url(self) -> String {
        self.0
    }
}

fn flag(value: &Value) -> bool {
    value == true || value == 1 || value == "1" || value == "true"
}

fn original(data: &Value) -> bool {
    ![
        "transcoded",
        "transcode",
        "is_transcoded",
        "video_transcoded",
        "audio_transcoded",
    ]
    .iter()
    .any(|key| flag(&data[key]))
        && !["type", "mode", "play_method"].iter().any(|key| {
            data[key]
                .as_str()
                .is_some_and(|s| s.to_ascii_lowercase().contains("transcod"))
        })
}

fn source(row: &Value) -> Option<Stream> {
    let path = row["url"].as_str()?;
    let info = &row["stream_info"];
    if row["provider"] != "kraska"
        || !menu::directory(path)
        || !original(row)
        || !original(info)
        || path.to_ascii_lowercase().contains("transcod")
    {
        return None;
    }
    let text = |k: &str| row[k].as_str().unwrap_or_default();
    let field = |key| menu::label(text(key)).trim().to_owned();
    // linfo identifies the audio tracks. The summary can include subtitles.
    let mut languages: Vec<_> = row["linfo"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|s| menu::label(s).trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    if languages.is_empty() {
        let summary = field("lang");
        for part in summary
            .split([',', '/', ';', '|', '+'])
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("tit"))
        {
            // Some summaries use spaces between codes. Preserve names
            // such as "Brazilian Portuguese" as a single language.
            if part.split_whitespace().all(|word| {
                (2..=3).contains(&word.len())
                    && word.bytes().all(|b| b.is_ascii_alphabetic())
            }) {
                languages.extend(part.split_whitespace().map(str::to_owned));
            } else {
                languages.push(part.to_owned());
            }
        }
    }
    let labels = StreamLabels {
        quality: field("quality"),
        video: field("vinfo"),
        audio: field("ainfo"),
        size: field("size"),
        languages,
    };
    let label = ["lang", "quality", "size", "vinfo", "ainfo"]
        .iter()
        .map(|&k| text(k).trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("   ");
    let mut details = Vec::new();
    if let Some(bps) = row["bitrate"].as_u64() {
        let rate = bps.saturating_add(5000) / 10000;
        details.push(format!("{}.{:02} Mbps", rate / 100, rate % 100));
    }
    if let Some(langs) = row["linfo"].as_array() {
        details.push(
            langs
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
    for field in [&row["grp"], &row["src"], &info["video"]["ratio"]] {
        if let Some(s) = field.as_str().filter(|s| !s.is_empty()) {
            details.push(s.into());
        }
    }
    Some(Stream {
        cues: cues(row),
        labels,
        label: if label.is_empty() {
            "Original".into()
        } else {
            menu::label(&label)
        },
        details: menu::label(&details.join("   ·   ")),
        path: path.into(),
    })
}

#[test]
fn source_keeps_audio_languages_separate_from_display_text() {
    let mut row = serde_json::json!({
        "provider":"kraska", "url":"/source/1",
        "lang":"CZ / EN / SK", "linfo":["en","cz",null,"","de"],
        "quality":"[B]2160p[/B]", "vinfo":"HEVC HDR",
        "ainfo":"Dolby Atmos", "size":"18.4 GB"
    });
    let stream = source(&row).unwrap();
    assert_eq!(stream.labels().languages, ["en", "cz", "de"]);
    assert_eq!(stream.labels().quality, "2160p");
    assert_eq!(stream.labels().audio, "Dolby Atmos");
    row["linfo"] = Value::Null;
    let stream = source(&row).unwrap();
    assert_eq!(stream.labels().languages, ["CZ", "EN", "SK"]);
    row["lang"] = Value::from("EN SK + Brazilian Portuguese +tit");
    let stream = source(&row).unwrap();
    assert_eq!(
        stream.labels().languages,
        ["EN", "SK", "Brazilian Portuguese"]
    );
    row["lang"] = Value::Null;
    assert!(source(&row).unwrap().labels().languages.is_empty());
}

// A provider may expose a signed original instead of a local session.
// Keep its exact encoding, and never forward API headers to the file host.
fn allows_direct(data: &Value) -> bool {
    if data.get("error").is_some() || !original(data) {
        return false;
    }
    let headers = &data["headers"];
    headers.is_null()
        || headers.as_array().is_some_and(Vec::is_empty)
        || headers.as_object().is_some_and(serde_json::Map::is_empty)
}

fn direct_movie(data: &Value) -> Option<Playback> {
    if !allows_direct(data) || !allows_direct(&data["data"]) {
        return None;
    }
    let link = [&data["url"], &data["link"], &data["data"]["link"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|s| s.starts_with("https://"))?;
    let parsed = crate::auth::file_url(link).ok()?;
    let path = parsed.path().to_ascii_lowercase();
    if !(path.ends_with(".mkv") || path.ends_with(".mp4"))
        || link.contains(['#', '|', '\\'])
        || link.to_ascii_lowercase().contains("transcod")
        || link.bytes().any(|b| !b.is_ascii_graphic())
    {
        return None;
    }
    Some(Playback(link.into(), EpisodeCues::default()))
}

impl Client {
    /// Load only the clicked movie's stream list. Never resolve a candidate
    /// while enumerating alternatives.
    pub fn streams(&mut self, movie: &Item) -> Result<Vec<Stream>> {
        let list = self.stream_list(movie, false)?;
        match list.warning {
            Some(error) => Err(error),
            None => Ok(list.rows),
        }
    }

    /// Load original sources, optionally bypassing the 30-second window.
    /// A temporary failure can return the previous list with a warning.
    pub fn stream_list(
        &mut self,
        movie: &Item,
        refresh: bool,
    ) -> Result<Listing<Stream>> {
        if movie.is_folder() {
            return Err(Error::Unsupported);
        }
        let path = movie.path.as_deref().ok_or(Error::Unsupported)?;
        // Shelf, search and Continue Watching share one session-only list
        // for the same prepared /Play request, regardless of entry point.
        self.listing(path, false, true, refresh, |_, data| {
            let rows = data["strms"].as_array().ok_or(Error::Response)?;
            let streams: Vec<_> = rows.iter().filter_map(source).collect();
            if streams.is_empty() || !original(data) {
                return Err(Error::NoStream);
            }
            Ok(streams)
        })
    }

    /// Prefer the chosen original file, using the helper for opaque sessions.
    /// The versioned identifier is opaque and cannot be used as a file ID.
    pub fn resolve(&mut self, stream: &Stream) -> Result<Playback> {
        self.resolve_with(stream, || None)
    }

    /// Use the platform's trusted local helper if no port was configured.
    /// Obtain the current port for each selection because it can change.
    pub fn resolve_with(
        &mut self,
        stream: &Stream,
        start: impl FnOnce() -> Option<u16>,
    ) -> Result<Playback> {
        self.check_wait()?;
        // A descriptor can mint a different identifier on every selection.
        // Keep static menus usable offline, but bypass both response caches.
        let data = match self.static_menu.get(&stream.path) {
            Some(data) if !data.is_null() => data.clone(),
            _ => self.request_api(&self.prepare(&stream.path, &[])?, false)?,
        };
        if !original(&data) || !original(&data["data"]) {
            return Err(Error::NoStream);
        }
        // Log the shape only. The descriptor, session and signed links
        // must never appear in the TV journal.
        let absolute = [&data["url"], &data["link"], &data["data"]["link"]]
            .iter()
            .any(|field| {
                field.as_str().is_some_and(|s| {
                    s.starts_with("https://") || s.starts_with("http://")
                })
            });
        eprintln!(
            "VideoEngine: SC descriptor versioned={} absolute_link={absolute}",
            !data["version"].is_null()
        );
        if let Some(mut movie) = direct_movie(&data) {
            if self.subscription()? == Subscription::Inactive {
                return Err(Error::Inactive);
            }
            eprintln!("VideoEngine: SC supplied direct Kra media");
            movie.1 = stream.cues;
            return Ok(movie);
        }
        let version = &data["version"];
        let number = version
            .as_u64()
            .or_else(|| version.as_str()?.parse().ok())
            .ok_or(Error::Response)?;
        let key = format!("v{number}");
        let value = data[&key]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(Error::Response)?;
        let port = self
            .settings
            .helper_port
            .or_else(start)
            .filter(|p| *p != 0)
            .ok_or(Error::Helper)?;
        if self.subscription()? == Subscription::Inactive {
            return Err(Error::Inactive);
        }
        let base = format!("http://127.0.0.1:{port}");
        let mut url =
            Url::parse(&format!("{base}/play")).map_err(|_| Error::Helper)?;
        url.query_pairs_mut()
            .append_pair("ident", &format!("{key}:{value}"))
            .append_pair("token", &self.state.session);
        let response = self.json(Request::get(url.as_str()), Vec::new())?;
        if let Some(movie) = direct_movie(&response) {
            eprintln!("VideoEngine: SC helper returned direct Kra media");
            return Ok(movie);
        }
        let link = response["url"].as_str().ok_or(Error::Helper)?;
        // A stream response must never redirect playback to a different
        // host, a playlist, a transcoder or an arbitrary local resource.
        let path =
            link.strip_prefix(&format!("{base}/")).ok_or(Error::Helper)?;
        let lower = path.to_ascii_lowercase();
        if !original(&response)
            || !original(&response["data"])
            || response.get("error").is_some()
            || path.is_empty()
            || path.contains(['#', '|', '\\'])
            || ["transcod", ".m3u", ".mpd"]
                .iter()
                .any(|part| lower.contains(part))
            || link.bytes().any(|b| !b.is_ascii_graphic())
        {
            return Err(Error::NoStream);
        }
        eprintln!("VideoEngine: SC helper returned a local session");
        Ok(Playback(link.into(), stream.cues))
    }
}
