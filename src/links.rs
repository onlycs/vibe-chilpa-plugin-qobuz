//! Qobuz links as references.

/// `(kind, id)` for a link to Qobuz's player, its share links or its store.
pub fn target(address: &str) -> Option<(&'static str, String)> {
    let parsed = url::Url::parse(address.trim()).ok()?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return None;
    }
    let host = parsed.host_str()?;
    let segments: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
    let kind = |word: &str| -> Option<&'static str> {
        match word {
            "album" => Some("album"),
            "track" => Some("track"),
            "artist" | "interpreter" => Some("artist"),
            "playlist" | "playlists" => Some("playlist"),
            _ => None,
        }
    };
    let valid = |id: &str| !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric());
    match host {
        // open.qobuz.com/album/<id>, play.qobuz.com/album/<id>
        "open.qobuz.com" | "play.qobuz.com" => {
            let kind = kind(segments.first()?)?;
            let id = segments.get(1)?;
            valid(id).then(|| (kind, id.to_string()))
        }
        // www.qobuz.com/<locale>/album/<slug>/<id>
        "www.qobuz.com" | "qobuz.com" => {
            let position = segments.iter().position(|s| kind(s).is_some())?;
            let kind = kind(segments[position])?;
            let id = segments.last()?;
            (segments.len() > position + 1 && valid(id)).then(|| (kind, id.to_string()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_share_and_store_links_are_recognized() {
        assert_eq!(target("https://open.qobuz.com/album/p0d55tt7gv3lc"), Some(("album", "p0d55tt7gv3lc".into())));
        assert_eq!(target("https://play.qobuz.com/track/12345?x=1"), Some(("track", "12345".into())));
        assert_eq!(target("https://play.qobuz.com/playlist/77"), Some(("playlist", "77".into())));
        assert_eq!(target("https://www.qobuz.com/us-en/album/night-drive-example/p0d55tt7gv3lc"), Some(("album", "p0d55tt7gv3lc".into())));
        assert_eq!(target("https://www.qobuz.com/fr-fr/interpreter/example-band/123"), Some(("artist", "123".into())));
        assert_eq!(target("https://www.qobuz.com/gb-en/playlists/jazz/4567"), Some(("playlist", "4567".into())));
    }

    #[test]
    fn other_links_are_not_claimed() {
        assert_eq!(target("https://example.org/album/1"), None);
        assert_eq!(target("https://open.qobuz.com/album/"), None);
        assert_eq!(target("https://www.qobuz.com/us-en/album"), None);
        assert_eq!(target("not a link"), None);
        assert_eq!(target("https://open.qobuz.com/album/a%2Fb"), None);
    }
}
