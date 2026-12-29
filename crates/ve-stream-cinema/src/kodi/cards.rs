//! The GUI receives public labels, ephemeral item keys and local images.
//! Provider routes, credentials and source descriptors stay in the worker.
use crate::{Artwork, ArtworkKey, Client, Error, Item, Result, Stream};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use image::{RgbImage, codecs::jpeg::JpegEncoder, imageops};
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};
use std::path::PathBuf;

pub(super) fn title(item: &Item) -> String {
    if item.is_next() {
        return "Ďalšia strana  ›".into();
    }
    if let Some(n) = item.season() {
        return if n == 0 {
            "Špeciály".into()
        } else {
            format!("Séria {n:02}")
        };
    }
    let name = &item.labels().name;
    if let Some((s, e)) = item.episode() {
        let code = format!("S{s:02}E{e:02}");
        if !name.contains(&code) {
            return format!("{code}  ·  {name}");
        }
    }
    name.clone()
}

pub(super) fn key(c: &Client, item: &Item) -> String {
    URL_SAFE_NO_PAD
        .encode(c.page_key(item.path.as_deref().unwrap_or(item.title())))
}

pub(super) fn cards(
    c: &Client,
    items: &[Item],
    show: Option<&Item>,
) -> Result<Value> {
    let history = c.history()?;
    let seen = history.seen(items)?;
    let saved = history.saved(items)?;
    let mut progress = history.resume_points(items)?;
    if let Some(show) = show
        && let Some((index, point)) = history.episode_progress(show, items)?
    {
        progress[index] = Some(point);
    }
    let mut cards = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let labels = item.labels();
        let details = [
            &labels.year,
            &labels.languages,
            &labels.genres,
            &labels.runtime,
            &labels.video,
            &labels.resolution,
            &labels.audio,
            &labels.channels,
        ]
        .into_iter()
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        let percent = item
            .progress()
            .or(progress[index])
            .filter(|p| p.duration_ms > 0)
            .map_or(0, |p| {
                (p.position_ms.saturating_mul(100) / p.duration_ms)
                    .clamp(1, 99)
            });
        let mut row = json!({
            "key": key(c, item),
            "canBookmark": show.is_none() && item.can_bookmark(),
            "saved": saved[index],
            "title": title(item), "details": details, "summary": item.summary(),
            "seen": seen[index], "progress": percent,
            "next": item.is_next(), "folder": item.is_folder(),
        });
        if let Some(path) = poster(c, item) {
            row["poster"] = json!(path);
        }
        cards.push(row);
    }
    Ok(Value::Array(cards))
}

pub(super) fn source(stream: &Stream) -> Value {
    let labels = stream.labels();
    let quality = match labels.quality.as_str() {
        "2160p" | "2160P" => "4K",
        "" if labels.video.is_empty() => "Originál",
        other => other,
    };
    let mut title = quality.to_owned();
    if !labels.video.is_empty() && !title.contains(&labels.video) {
        title = format!("{title} {}", labels.video).trim().to_owned();
    }
    let languages = labels.languages.join(", ");
    let details = [
        languages.as_str(),
        labels.audio.trim_matches(['[', ']']),
        labels.size.as_str(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    json!({"title": title, "details": details, "summary": stream.details()})
}

fn poster(c: &Client, item: &Item) -> Option<PathBuf> {
    c.posters.path(item.artwork_key()?, false).ok().flatten()
}

pub(super) fn artwork(
    c: &mut Client,
    item: &Item,
    wash: bool,
) -> Result<Value> {
    let decoded = c.cache_artwork(item, Artwork::Poster)?;
    let Some(path) = poster(c, item) else {
        return Ok(json!({}));
    };
    let mut result = json!({"poster":path});
    if wash && let Ok(Some(background)) = backdrop(c, item, decoded) {
        result["wash"] = json!(background);
    }
    Ok(result)
}

// Match VideoEngine's Picture::soften after focus settles. Reuse the
// existing sharded, atomic poster store so clearing covers also clears
// these small derivatives. No fanart request or second network fetch.
fn backdrop(
    c: &Client,
    item: &Item,
    decoded: Option<RgbImage>,
) -> Result<Option<PathBuf>> {
    let id = item.artwork_key().ok_or(Error::Response)?;
    let bytes = digest(&SHA256, format!("wash-v1/{}", id.hex()).as_bytes());
    let key =
        ArtworkKey::from_bytes(bytes.as_ref().try_into().expect("SHA256"));
    if let Some(path) = c.posters.path(key, false)? {
        return Ok(Some(path));
    }
    let image = match decoded {
        Some(image) => image,
        None => {
            c.cached_artwork(item, Artwork::Poster)?.ok_or(Error::Response)?
        }
    };
    let tiny = imageops::thumbnail(&image, 40, 60);
    let wash = imageops::blur(&tiny, 3.5);
    let mut jpeg = Vec::new();
    JpegEncoder::new(&mut jpeg)
        .encode_image(&wash)
        .map_err(|_| Error::Response)?;
    c.posters.store(key, &jpeg)?;
    c.posters.path(key, false)
}
