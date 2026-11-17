//! Qobuz objects as the host's items. References are `<kind>:<qobuz id>`.

use serde_json::{json, Map, Value};

pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

/// An id that Qobuz sends as a number or a string.
pub fn id(value: &Value) -> String {
    match value.get("id") {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

/// The id after `<kind>:`, without any `@context`; empty when the kind differs.
pub fn key<'a>(reference: &'a str, kind: &str) -> &'a str {
    let base = reference.split('@').next().unwrap_or("");
    match base.split_once(':') {
        Some((k, rest)) if k == kind && !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric()) => rest,
        _ => "",
    }
}

fn put(map: &mut Map<String, Value>, key: &str, value: Value) {
    let empty = match &value {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        _ => false,
    };
    if !empty {
        map.insert(key.to_string(), value);
    }
}

fn titled(value: &Value) -> String {
    let title = text(value, "title").trim();
    let version = text(value, "version").trim();
    if version.is_empty() || title.contains(version) { title.to_string() } else { format!("{title} ({version})") }
}

fn https(url: &str) -> Value {
    if url.starts_with("https://") || url.starts_with("http://") { json!(url) } else { Value::Null }
}

fn album_image(album: &Value) -> Value {
    let image = &album["image"];
    for size in ["large", "extralarge", "mega", "small", "thumbnail"] {
        if let Some(url) = image.get(size).and_then(Value::as_str) {
            return https(url);
        }
    }
    Value::Null
}

fn artist_image(artist: &Value) -> Value {
    if let Some(image) = artist.get("image").filter(|i| i.is_object()) {
        for size in ["large", "extralarge", "mega", "medium", "small"] {
            if let Some(url) = image.get(size).and_then(Value::as_str) {
                return https(url);
            }
        }
    }
    https(text(artist, "picture"))
}

fn playlist_image(playlist: &Value) -> Value {
    for list in ["image_rectangle", "images300", "images150", "images"] {
        if let Some(url) = playlist.get(list).and_then(Value::as_array).and_then(|l| l.first()).and_then(Value::as_str) {
            return https(url);
        }
    }
    Value::Null
}

/// Qobuz gives the sampling rate in kHz.
pub fn quality(value: &Value) -> Value {
    let bits = value.get("maximum_bit_depth").and_then(Value::as_u64);
    let rate = value.get("maximum_sampling_rate").and_then(Value::as_f64).map(|khz| (khz * 1000.0).round() as u64);
    let (Some(bits), Some(rate)) = (bits, rate) else { return Value::Null };
    let mut quality = json!({"codec": "flac", "bits": bits, "rate": rate});
    if bits > 16 || rate > 48_000 || value.get("hires_streamable").and_then(Value::as_bool) == Some(true) {
        quality["tier"] = json!("hi_res");
    }
    quality
}

fn explicit(value: &Value) -> Value {
    value.get("parental_warning").and_then(Value::as_bool).map(Value::Bool).unwrap_or(Value::Null)
}

fn availability(value: &Value) -> Value {
    if value.get("streamable").and_then(Value::as_bool) == Some(false) { json!(false) } else { Value::Null }
}

pub fn album(value: &Value) -> Value {
    let mut map = Map::new();
    map.insert("kind".into(), json!("album"));
    map.insert("ref".into(), json!(format!("album:{}", id(value))));
    put(&mut map, "title", json!(titled(value)));
    let artist = &value["artist"];
    put(&mut map, "artist", json!(text(artist, "name")));
    if !id(artist).is_empty() {
        map.insert("artist_ref".into(), json!(format!("artist:{}", id(artist))));
    }
    put(&mut map, "image", album_image(value));
    let date = [text(value, "release_date_original"), text(value, "release_date_stream")]
        .into_iter().find(|d| !d.is_empty()).unwrap_or("");
    put(&mut map, "release_date", json!(date));
    if let Some(year) = date.get(..4).and_then(|y| y.parse::<u32>().ok()) {
        map.insert("year".into(), json!(year));
    }
    put(&mut map, "genre", json!(text(&value["genre"], "name")));
    put(&mut map, "label", json!(text(&value["label"], "name")));
    put(&mut map, "explicit", explicit(value));
    put(&mut map, "quality", quality(value));
    put(&mut map, "available", availability(value));
    put(&mut map, "upc", json!(text(value, "upc")));
    Value::Object(map)
}

/// A track; `album` supplies the album when the track is listed under one.
pub fn track(value: &Value, album: Option<&Value>) -> Value {
    let album = value.get("album").filter(|a| a.is_object()).or(album).unwrap_or(&Value::Null);
    let mut map = Map::new();
    map.insert("kind".into(), json!("track"));
    map.insert("ref".into(), json!(format!("track:{}", id(value))));
    put(&mut map, "title", json!(titled(value)));
    let performer = value.get("performer").filter(|p| p.is_object()).unwrap_or(&album["artist"]);
    put(&mut map, "artist", json!(text(performer, "name")));
    if !id(performer).is_empty() {
        map.insert("artist_ref".into(), json!(format!("artist:{}", id(performer))));
    }
    if album.is_object() {
        put(&mut map, "album", json!(titled(album)));
        if !id(album).is_empty() {
            map.insert("album_ref".into(), json!(format!("album:{}", id(album))));
        }
        put(&mut map, "image", album_image(album));
    }
    if let Some(seconds) = value.get("duration").and_then(Value::as_u64) {
        map.insert("duration_ms".into(), json!(seconds * 1000));
    }
    put(&mut map, "track_number", value.get("track_number").cloned().unwrap_or(Value::Null));
    put(&mut map, "disc_number", value.get("media_number").cloned().unwrap_or(Value::Null));
    put(&mut map, "isrc", json!(text(value, "isrc")));
    put(&mut map, "explicit", explicit(value));
    put(&mut map, "quality", quality(value));
    put(&mut map, "available", availability(value));
    Value::Object(map)
}

pub fn artist(value: &Value) -> Value {
    let mut map = Map::new();
    map.insert("kind".into(), json!("artist"));
    map.insert("ref".into(), json!(format!("artist:{}", id(value))));
    let name = text(value, "name");
    put(&mut map, "title", json!(if name.is_empty() { text(&value["name"], "display") } else { name }));
    put(&mut map, "image", artist_image(value));
    Value::Object(map)
}

pub fn playlist(value: &Value) -> Value {
    let mut map = Map::new();
    map.insert("kind".into(), json!("playlist"));
    map.insert("ref".into(), json!(format!("playlist:{}", id(value))));
    put(&mut map, "title", json!(text(value, "name")));
    put(&mut map, "artist", json!(text(&value["owner"], "name")));
    put(&mut map, "description", json!(text(value, "description")));
    put(&mut map, "image", playlist_image(value));
    put(&mut map, "tracks", value.get("tracks_count").cloned().unwrap_or(Value::Null));
    put(&mut map, "public", value.get("is_public").cloned().unwrap_or(Value::Null));
    put(&mut map, "updated_at", value.get("updated_at").cloned().unwrap_or(Value::Null));
    map.insert("editable".into(), json!(false));
    Value::Object(map)
}

/// The items of `<value>.<field>.items`, mapped and without empty ids.
pub fn list(value: &Value, field: &str, map: impl Fn(&Value) -> Value) -> Vec<Value> {
    value.get(field).and_then(|f| f.get("items")).and_then(Value::as_array).map(|items| {
        items.iter().filter(|item| !id(item).is_empty()).map(map).collect()
    }).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn album_json() -> Value {
        json!({"id": "p0d55tt7gv3lc", "title": "Night Drive", "version": "Deluxe", "upc": "123",
            "artist": {"id": 3, "name": "Example Band"}, "image": {"small": "https://static.qobuz.com/s.jpg", "large": "https://static.qobuz.com/l.jpg"},
            "release_date_original": "2019-05-03", "genre": {"name": "Rock"}, "label": {"name": "Label"},
            "parental_warning": false, "maximum_bit_depth": 24, "maximum_sampling_rate": 96, "streamable": true})
    }

    #[test]
    fn albums_carry_navigation_quality_and_dates() {
        let item = album(&album_json());
        assert_eq!(item["ref"], "album:p0d55tt7gv3lc");
        assert_eq!(item["title"], "Night Drive (Deluxe)");
        assert_eq!(item["artist_ref"], "artist:3");
        assert_eq!(item["image"], "https://static.qobuz.com/l.jpg");
        assert_eq!(item["year"], 2019);
        assert_eq!(item["quality"], json!({"codec": "flac", "bits": 24, "rate": 96000, "tier": "hi_res"}));
        assert!(item.get("available").is_none());
    }

    #[test]
    fn tracks_take_their_album_and_performer() {
        let raw = json!({"id": 90, "title": "Song", "duration": 241, "track_number": 1, "media_number": 2,
            "performer": {"id": 4, "name": "Singer"}, "isrc": "X", "streamable": false,
            "maximum_bit_depth": 16, "maximum_sampling_rate": 44.1});
        let item = track(&raw, Some(&album_json()));
        assert_eq!(item["ref"], "track:90");
        assert_eq!(item["album_ref"], "album:p0d55tt7gv3lc");
        assert_eq!(item["artist"], "Singer");
        assert_eq!(item["duration_ms"], 241_000);
        assert_eq!(item["disc_number"], 2);
        assert_eq!(item["available"], false);
        assert_eq!(item["quality"], json!({"codec": "flac", "bits": 16, "rate": 44100}));
    }

    #[test]
    fn references_are_validated() {
        assert_eq!(key("track:90@playlist:5", "track"), "90");
        assert_eq!(key("album:abc", "track"), "");
        assert_eq!(key("track:", "track"), "");
        assert_eq!(key("track:9/../x", "track"), "");
    }

    #[test]
    fn playlists_and_artists_map() {
        let item = playlist(&json!({"id": 5, "name": "Mix", "owner": {"name": "Me"}, "tracks_count": 3,
            "images300": ["https://static.qobuz.com/p.jpg"]}));
        assert_eq!((item["ref"].as_str(), item["tracks"].as_u64(), item["editable"].as_bool()), (Some("playlist:5"), Some(3), Some(false)));
        let item = artist(&json!({"id": 3, "name": "Band", "image": {"large": "https://static.qobuz.com/a.jpg"}}));
        assert_eq!(item["image"], "https://static.qobuz.com/a.jpg");
        assert_eq!(list(&json!({"albums": {"items": [album_json(), {"title": "no id"}]}}), "albums", album).len(), 1);
    }
}
