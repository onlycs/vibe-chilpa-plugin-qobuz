//! Search, browsing, the library and favorites.

use crate::api::{Api, Signing};
use crate::error::{Failure, Result};
use crate::items::{self, key, list, text};
use serde_json::{json, Value};

fn param_str<'a>(params: &'a Value, name: &str) -> &'a str {
    params.get(name).and_then(Value::as_str).unwrap_or("")
}

fn param_u64(params: &Value, name: &str, default: u64, max: u64) -> u64 {
    params.get(name).and_then(Value::as_u64).unwrap_or(default).min(max)
}

fn required<'a>(params: &'a Value, kind: &str) -> Result<&'a str> {
    let id = key(param_str(params, "ref"), kind);
    if id.is_empty() { Err(Failure::invalid(format!("Not a Qobuz {kind} reference."))) } else { Ok(id) }
}

pub fn search(api: &Api, params: &Value) -> Result<Value> {
    let query = param_str(params, "text").trim();
    let limit = param_u64(params, "limit", 20, 50).max(1);
    if query.is_empty() {
        return Ok(json!({"artists": [], "albums": [], "tracks": [], "playlists": []}));
    }
    let reply = api.get("/catalog/search", &[("limit", limit.to_string()), ("offset", "0".into()), ("query", query.to_string())])?;
    Ok(json!({
        "artists": list(&reply, "artists", items::artist),
        "albums": list(&reply, "albums", items::album),
        "tracks": list(&reply, "tracks", |t| items::track(t, None)),
        "playlists": list(&reply, "playlists", items::playlist),
    }))
}

pub fn track(api: &Api, params: &Value) -> Result<Value> {
    let id = required(params, "track")?;
    let raw = api.get("/track/get", &[("track_id", id.to_string())])?;
    Ok(json!({"track": items::track(&raw, None)}))
}

pub fn album(api: &Api, params: &Value) -> Result<Value> {
    let id = required(params, "album")?;
    let raw = match api.get("/album/get", &[("album_id", id.to_string())]) {
        Err(failure) if failure.data.as_ref().and_then(|d| d.get("status")) == Some(&json!(404)) => {
            return Ok(json!({"availability": "unavailable", "tracks": []}));
        }
        other => other?,
    };
    let tracks: Vec<Value> = raw["tracks"]["items"].as_array().map(|tracks| {
        tracks.iter().filter(|t| !items::id(t).is_empty()).map(|t| items::track(t, Some(&raw))).collect()
    }).unwrap_or_default();
    let offset = param_u64(params, "offset", 0, u64::MAX) as usize;
    let limit = param_u64(params, "limit", 10_000, 10_000) as usize;
    let tracks: Vec<Value> = tracks.into_iter().skip(offset).take(limit).collect();
    let mut album = items::album(&raw);
    if let Some(description) = raw.get("description").and_then(Value::as_str).filter(|d| !d.is_empty()) {
        album["description"] = json!(description);
    }
    if let Some(copyright) = raw.get("copyright").and_then(Value::as_str).filter(|c| !c.is_empty()) {
        album["copyright"] = json!(copyright);
    }
    Ok(json!({"album": album, "tracks": tracks}))
}

pub fn playlist(api: &Api, params: &Value) -> Result<Value> {
    const PAGE: u64 = 500;
    let id = required(params, "playlist")?;
    let mut offset = param_u64(params, "offset", 0, u64::MAX);
    let wanted = param_u64(params, "limit", 10_000, 10_000);
    let mut tracks = Vec::new();
    let mut header = Value::Null;
    loop {
        let size = PAGE.min(wanted - tracks.len() as u64);
        let raw = api.get("/playlist/get", &[("extra", "tracks".into()), ("limit", size.to_string()),
            ("offset", offset.to_string()), ("playlist_id", id.to_string())])?;
        let page = raw["tracks"]["items"].as_array().cloned().unwrap_or_default();
        let total = raw["tracks"]["total"].as_u64().unwrap_or(0);
        tracks.extend(page.iter().filter(|t| !items::id(t).is_empty()).map(|t| items::track(t, None)));
        if header.is_null() {
            header = items::playlist(&raw);
        }
        offset += page.len() as u64;
        if page.is_empty() || offset >= total || tracks.len() as u64 >= wanted {
            break;
        }
    }
    Ok(json!({"playlist": header, "tracks": tracks}))
}

pub fn artist(api: &Api, params: &Value) -> Result<Value> {
    let id = required(params, "artist")?;
    let raw = api.get("/artist/get", &[("artist_id", id.to_string()), ("extra", "albums".into()), ("limit", "200".into()), ("offset", "0".into())])?;
    let mut albums = list(&raw, "albums", items::album);
    // A release keeps the artist's own reference so the host lists it as theirs.
    let own = format!("artist:{id}");
    let (own_albums, appears): (Vec<Value>, Vec<Value>) = albums.drain(..).partition(|album| album["artist_ref"] == json!(own));
    let mut result = json!({"artist": items::artist(&raw), "albums": own_albums});
    if !appears.is_empty() {
        result["shelves"] = json!([{"title": "Appears on", "items": appears}]);
    }
    Ok(result)
}

/// Editorial album lists, the same ones the Qobuz player shows.
const HOME: [(&str, &str); 5] = [
    ("new-releases", "New releases"),
    ("press-awards", "Press awards"),
    ("qobuzissims", "Qobuzissimes"),
    ("most-streamed", "Most streamed"),
    ("ideal-discography", "Ideal discography"),
];

pub fn home(api: &Api) -> Result<Value> {
    let results: Vec<Result<Value>> = std::thread::scope(|scope| {
        let handles: Vec<_> = HOME.iter().map(|(kind, title)| scope.spawn(move || {
            let raw = api.get("/album/getFeatured", &[("limit", "30".into()), ("offset", "0".into()), ("type", kind.to_string())])?;
            Ok(json!({"title": title, "items": list(&raw, "albums", items::album)}))
        })).collect();
        handles.into_iter().map(|handle| handle.join().unwrap_or_else(|_| Err(Failure::new("A Discover list failed.")))).collect()
    });
    let mut shelves = Vec::new();
    let mut first_error = None;
    for result in results {
        match result {
            Ok(shelf) if shelf["items"].as_array().is_some_and(|items| !items.is_empty()) => shelves.push(shelf),
            Ok(_) => {}
            Err(failure) => { first_error.get_or_insert(failure); }
        }
    }
    match (shelves.is_empty(), first_error) {
        (true, Some(failure)) => Err(failure),
        _ => Ok(json!({"shelves": shelves})),
    }
}

pub fn library(api: &Api, params: &Value) -> Result<Value> {
    let offset = param_u64(params, "offset", 0, u64::MAX).to_string();
    let limit = param_u64(params, "limit", 500, 500).max(1).to_string();
    match param_str(params, "kind") {
        kind @ ("albums" | "tracks" | "artists") => {
            // Qobuz signs this list over no parameters, as QBZ does.
            let reply = api.get_with("/favorite/getUserFavorites",
                &[("limit", limit), ("offset", offset), ("type", kind.to_string())], Signing::Over(&[]))?;
            let section = &reply[kind];
            let items = match kind {
                "albums" => list(&reply, kind, items::album),
                "tracks" => list(&reply, kind, |t| items::track(t, None)),
                _ => list(&reply, kind, items::artist),
            };
            Ok(json!({"items": items, "total": section["total"].as_u64().unwrap_or(items.len() as u64)}))
        }
        "playlists" => {
            let reply = api.get("/playlist/getUserPlaylists", &[("limit", limit), ("offset", offset)])?;
            let items = list(&reply, "playlists", items::playlist);
            Ok(json!({"items": items, "total": reply["playlists"]["total"].as_u64().unwrap_or(items.len() as u64)}))
        }
        _ => Err(Failure::invalid("Unknown library tab.")),
    }
}

pub fn set_favorite(api: &Api, params: &Value) -> Result<Value> {
    let id = required(params, "track")?;
    let on = params.get("on").and_then(Value::as_bool).ok_or_else(|| Failure::invalid("Missing favorite state."))?;
    let path = if on { "/favorite/create" } else { "/favorite/delete" };
    api.get(path, &[("track_ids", id.to_string())])?;
    Ok(json!({}))
}

/// An item for a Qobuz link, with its title when Qobuz answers in time.
pub fn link(api: &Api, params: &Value) -> Result<Value> {
    let Some((kind, id)) = crate::links::target(param_str(params, "url")) else { return Ok(json!({})) };
    let reference = format!("{kind}:{id}");
    let detail = match kind {
        "album" => api.get("/album/get", &[("album_id", id.clone())]).map(|raw| items::album(&raw)),
        "track" => api.get("/track/get", &[("track_id", id.clone())]).map(|raw| items::track(&raw, None)),
        "artist" => api.get("/artist/get", &[("artist_id", id.clone())]).map(|raw| items::artist(&raw)),
        _ => api.get("/playlist/get", &[("playlist_id", id.clone())]).map(|raw| items::playlist(&raw)),
    };
    Ok(match detail {
        Ok(item) if text(&item, "ref") == reference => item,
        _ => json!({"kind": kind, "ref": reference}),
    })
}
