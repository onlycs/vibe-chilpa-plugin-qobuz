//! The application identity of the Qobuz web player.
//!
//! Qobuz signs API requests with an application id and secret that ship in
//! the web player's JavaScript bundle. Like QBZ, the plugin reads them from
//! the current bundle and caches them by bundle version in its cache
//! directory; they are application material, never account credentials.

use crate::error::{Failure, Result};
use base64::Engine;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;

pub const LOGIN_PAGE: &str = "https://play.qobuz.com/login";
pub const BUNDLE_BASE: &str = "https://play.qobuz.com";
const FETCH_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Debug, Clone, PartialEq)]
pub struct Bundle {
    pub version: String,
    pub app_id: String,
    pub secrets: Vec<String>,
    /// The key `/oauth/callback` needs to exchange a sign-in code.
    pub private_key: Option<String>,
    /// The secret Qobuz accepted, once one was tested.
    pub validated: Option<String>,
}

impl Bundle {
    pub fn to_json(&self) -> Value {
        json!({"version": self.version, "app_id": self.app_id, "secrets": self.secrets,
            "private_key": self.private_key, "validated": self.validated})
    }

    pub fn from_json(value: &Value) -> Option<Bundle> {
        let app_id = value.get("app_id")?.as_str()?.to_string();
        let secrets: Vec<String> = value.get("secrets")?.as_array()?.iter()
            .filter_map(|s| s.as_str().map(str::to_string)).filter(|s| !s.is_empty()).collect();
        if app_id.is_empty() || secrets.is_empty() {
            return None;
        }
        let text = |key: &str| value.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        let validated = text("validated").filter(|secret| secrets.contains(secret));
        Some(Bundle { version: text("version").unwrap_or_default(), app_id, secrets, private_key: text("private_key"), validated })
    }

    /// The secret to sign with: the validated one, or the first candidate.
    pub fn secret(&self) -> &str {
        self.validated.as_deref().unwrap_or(&self.secrets[0])
    }
}

fn get_text(http: &reqwest::blocking::Client, url: &str) -> Result<String> {
    let response = http.get(url).timeout(FETCH_TIMEOUT).send()
        .map_err(|_| Failure::new("Qobuz could not be reached. Check the connection and try again."))?;
    if !response.status().is_success() {
        return Err(Failure::new("The Qobuz web player did not answer as expected.").status(response.status().as_u16()));
    }
    response.text().map_err(|_| Failure::new("The Qobuz web player could not be read."))
}

/// Reads the login page, then its bundle, and extracts the application identity.
pub fn fetch(http: &reqwest::blocking::Client) -> Result<Bundle> {
    let page = get_text(http, LOGIN_PAGE)?;
    let path = bundle_path(&page).ok_or_else(|| Failure::new("The Qobuz web player changed; this plugin needs an update."))?;
    let source = get_text(http, &format!("{BUNDLE_BASE}{path}"))?;
    parse(&path, &source).ok_or_else(|| Failure::new("The Qobuz web player changed; this plugin needs an update."))
}

pub fn parse(path: &str, source: &str) -> Option<Bundle> {
    let app_id = app_id(source)?;
    let secrets = secrets(source);
    if secrets.is_empty() {
        return None;
    }
    let version = path.trim_start_matches("/resources/").trim_end_matches("/bundle.js").to_string();
    Some(Bundle { version, app_id, secrets, private_key: private_key(source), validated: None })
}

pub fn bundle_path(html: &str) -> Option<String> {
    let re = Regex::new(r#"<script src="(/resources/\d+\.\d+\.\d+-[a-z]\d{3}/bundle\.js)"></script>"#).unwrap();
    re.captures(html).and_then(|caps| caps.get(1)).map(|m| m.as_str().to_string())
}

fn app_id(source: &str) -> Option<String> {
    let re = Regex::new(r#"production:\{api:\{appId:"(\d{9})""#).unwrap();
    re.captures(source).and_then(|caps| caps.get(1)).map(|m| m.as_str().to_string())
}

/// Each secret is a seed (`initialSeed("…", window.utimezone.<zone>)`) joined
/// with the `info` and `extras` of the matching zone, minus the last 44
/// characters, base64-decoded.
fn secrets(source: &str) -> Vec<String> {
    let seed_re = Regex::new(r#"[a-z]\.initialSeed\("([\w=]+)",window\.utimezone\.([a-z]+)\)"#).unwrap();
    let mut seeds: HashMap<String, String> = HashMap::new();
    let mut zones = Vec::new();
    for caps in seed_re.captures_iter(source) {
        let zone = caps[2].to_string();
        if seeds.insert(zone.clone(), caps[1].to_string()).is_none() {
            zones.push(zone);
        }
    }
    let mut secrets = Vec::new();
    if !zones.is_empty() {
        let names: Vec<String> = zones.iter().map(|zone| {
            let mut chars = zone.chars();
            chars.next().map(|first| first.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
        }).collect();
        let info_re = Regex::new(&format!(
            r#"name:"\w+/({})",info:"([\w=]+)",extras:"([\w=]+)""#, names.join("|"))).unwrap();
        for caps in info_re.captures_iter(source) {
            let Some(seed) = seeds.get(&caps[1].to_lowercase()) else { continue };
            let combined = format!("{seed}{}{}", &caps[2], &caps[3]);
            if combined.len() <= 44 {
                continue;
            }
            let trimmed = &combined[..combined.len() - 44];
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(trimmed) {
                if let Ok(secret) = String::from_utf8(bytes) {
                    if !secret.is_empty() && !secrets.contains(&secret) {
                        secrets.push(secret);
                    }
                }
            }
        }
    }
    if secrets.is_empty() {
        let simple = Regex::new(r#"appSecret:"([a-f0-9]{32})""#).unwrap();
        secrets.extend(simple.captures_iter(source).map(|caps| caps[1].to_string()));
    }
    secrets
}

fn private_key(source: &str) -> Option<String> {
    let re = Regex::new(r#"privateKey:\s*"([A-Za-z0-9]{6,30})""#).unwrap();
    re.captures(source).and_then(|caps| caps.get(1)).map(|m| m.as_str().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(secret: &str) -> String {
        // The bundle keeps 44 characters of padding after the payload.
        base64::engine::general_purpose::STANDARD.encode(secret) + &"A".repeat(44)
    }

    #[test]
    fn the_bundle_path_comes_from_the_login_page() {
        let html = r#"<html><script src="/resources/8.1.0-b019/bundle.js"></script></html>"#;
        assert_eq!(bundle_path(html).as_deref(), Some("/resources/8.1.0-b019/bundle.js"));
        assert_eq!(bundle_path("<html></html>"), None);
    }

    #[test]
    fn app_id_secrets_and_private_key_are_extracted() {
        let payload = encoded("0123456789abcdef0123456789abcdef");
        // Split the payload across seed, info and extras like the real bundle.
        let (seed, rest) = payload.split_at(10);
        let (info, extras) = rest.split_at(20);
        let source = format!(
            r#"x={{production:{{api:{{appId:"123456789",appSecret:"zzz"}}}}}};a.initialSeed("{seed}",window.utimezone.berlin);
            b={{name:"Europe/Berlin",info:"{info}",extras:"{extras}"}};c={{privateKey:"abcDEF123"}}"#);
        let bundle = parse("/resources/8.1.0-b019/bundle.js", &source).unwrap();
        assert_eq!(bundle.version, "8.1.0-b019");
        assert_eq!(bundle.app_id, "123456789");
        assert_eq!(bundle.secrets, vec!["0123456789abcdef0123456789abcdef".to_string()]);
        assert_eq!(bundle.private_key.as_deref(), Some("abcDEF123"));
    }

    #[test]
    fn a_bundle_without_secrets_is_rejected() {
        assert!(parse("/resources/1.0.0-a001/bundle.js", r#"production:{api:{appId:"123456789""#).is_none());
    }

    #[test]
    fn the_cache_round_trips_and_drops_a_stale_validation() {
        let bundle = Bundle { version: "v".into(), app_id: "1".into(), secrets: vec!["a".into(), "b".into()],
            private_key: None, validated: Some("b".into()) };
        assert_eq!(Bundle::from_json(&bundle.to_json()).unwrap(), bundle);
        let mut stale = bundle.to_json();
        stale["validated"] = json!("c");
        assert_eq!(Bundle::from_json(&stale).unwrap().secret(), "a");
        assert!(Bundle::from_json(&json!({"app_id": "1", "secrets": []})).is_none());
    }
}
