//! Resolving a track to the address the host plays.
//!
//! `track/getFileUrl` answers a time-limited CDN address of the original
//! file (FLAC, or MP3 at format 5). The host reads it with plain range
//! requests and follows no redirects, so the plugin follows any redirect
//! itself first and hands over the final address.

use crate::api::{decode, file_url_params, Api, Signing};
use crate::error::{Failure, Result};
use crate::items::key;
use serde_json::{json, Value};
use std::time::Duration;

/// Qobuz formats, best first: 24-bit up to 192 kHz, 24-bit up to 96 kHz,
/// 16-bit 44.1 kHz, MP3 320 kbps.
pub const FORMATS: [u32; 4] = [27, 7, 6, 5];

pub fn label(format: u32) -> &'static str {
    match format {
        27 => "Hi-Res up to 24-bit / 192 kHz",
        7 => "Hi-Res up to 24-bit / 96 kHz",
        6 => "CD 16-bit / 44.1 kHz",
        _ => "MP3 320 kbps",
    }
}

/// The best format the preference and the output device allow.
pub fn choose(preference: u32, output: &Value) -> u32 {
    let mut cap = 27;
    let rate = output.get("max_rate").and_then(Value::as_u64);
    let bits = output.get("max_bits").and_then(Value::as_u64);
    if rate.is_some_and(|r| r < 176_400) {
        cap = 7;
    }
    if rate.is_some_and(|r| r < 88_200) || bits.is_some_and(|b| b <= 16) {
        cap = 6;
    }
    let rank = |format: u32| FORMATS.iter().position(|f| *f == format).unwrap_or(0);
    let preference = if FORMATS.contains(&preference) { preference } else { 27 };
    FORMATS[rank(preference).max(rank(cap))]
}

/// A restriction that means "this format is not the one you asked for".
fn restricted(reply: &Value) -> bool {
    reply.get("restrictions").and_then(Value::as_array).is_some_and(|list| list.iter().any(|r| {
        matches!(r.get("code").and_then(Value::as_str), Some("FormatRestrictedByFormatAvailability" | "SampleRestrictedByRightHolders"))
    }))
}

fn usable(address: &str) -> bool {
    url::Url::parse(address).is_ok_and(|u| u.scheme() == "https" && u.username().is_empty() && u.password().is_none())
}

/// Follows redirects without credentials and returns the final address.
fn settle(address: &str) -> Result<String> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(crate::api::USER_AGENT)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|_| Failure::new("The audio address could not be checked."))?;
    let mut current = address.to_string();
    for _ in 0..4 {
        if !usable(&current) {
            return Err(Failure::new("Qobuz returned an unsupported streaming address."));
        }
        let response = client.get(&current).header("Range", "bytes=0-0").send()
            .map_err(|_| Failure::new("The Qobuz audio server could not be reached."))?;
        let status = response.status().as_u16();
        match status {
            200 | 206 => return Ok(current),
            300..=399 => {
                let location = response.headers().get("location").and_then(|v| v.to_str().ok()).unwrap_or("");
                current = url::Url::parse(&current).and_then(|base| base.join(location)).map(|u| u.to_string())
                    .map_err(|_| Failure::new("Qobuz returned an unsupported streaming address."))?;
            }
            _ => return Err(Failure::new("The Qobuz audio server refused this track.").status(status)),
        }
    }
    Err(Failure::new("Too many streaming redirects."))
}

pub fn resolve(api: &Api, params: &Value, preference: u32) -> Result<Value> {
    let id = key(params.get("ref").and_then(Value::as_str).unwrap_or(""), "track");
    let track_id: u64 = id.parse().map_err(|_| Failure::invalid("Not a Qobuz track reference."))?;
    let first = choose(preference, params.get("output").unwrap_or(&Value::Null));
    let (stream, details) = std::thread::scope(|scope| {
        // Track details only add normalization; playback does not wait on them failing.
        let details = scope.spawn(|| api.get("/track/get", &[("track_id", track_id.to_string())]).ok());
        let stream = file_url(api, track_id, first);
        (stream, details.join().ok().flatten())
    });
    let (reply, format) = stream?;
    let address = settle(reply["url"].as_str().unwrap_or(""))?;
    let mime = reply.get("mime_type").and_then(Value::as_str).unwrap_or("");
    let codec = if format == 5 || mime.contains("mpeg") { "mp3" } else { "flac" };
    let mut result = json!({"url": address, "format": {"codec": codec}});
    if let (Some(bits), Some(khz)) = (reply.get("bit_depth").and_then(Value::as_u64), reply.get("sampling_rate").and_then(Value::as_f64)) {
        result["format"]["bits"] = json!(bits);
        result["format"]["rate"] = json!((khz * 1000.0).round() as u64);
    }
    if let Some(normalization) = details.as_ref().and_then(normalization) {
        result["normalization"] = normalization;
    }
    if reply.get("sample").and_then(Value::as_bool) == Some(true) {
        result["preview"] = json!(true);
    }
    Ok(result)
}

/// Asks for the format and then each lower one, like QBZ: a format with a
/// restriction is skipped, an account or signature failure ends the search.
fn file_url(api: &Api, track_id: u64, first: u32) -> Result<(Value, u32)> {
    let start = FORMATS.iter().position(|f| *f == first).unwrap_or(0);
    let mut last = Failure::new("This track is not available to stream on Qobuz.");
    for format in &FORMATS[start..] {
        let params = file_url_params(track_id, *format);
        let (status, body) = api.get_raw("/track/getFileUrl", &params, Signing::Params)?;
        if matches!(status, 400 | 401 | 403 | 429) {
            return Err(match decode(status, &body) {
                Err(failure) if status == 400 => Failure { message: "Qobuz rejected the request signature; this plugin may need an update.".into(), ..failure },
                Err(failure) => failure,
                Ok(_) => last,
            });
        }
        match decode(status, &body) {
            Ok(reply) if reply["url"].as_str().is_some_and(|u| !u.is_empty()) && !restricted(&reply) => return Ok((reply, *format)),
            Ok(_) => {}
            Err(failure) => last = failure,
        }
    }
    Err(last)
}

/// Qobuz's ReplayGain values: gain in dB, peak as a linear amplitude.
pub fn normalization(track: &Value) -> Option<Value> {
    let info = track.get("audio_info")?;
    let gain = info.get("replaygain_track_gain").and_then(Value::as_f64).filter(|g| g.is_finite())?;
    let mut result = json!({"gain_db": gain, "source": "provider", "scope": "track"});
    if let Some(peak) = info.get("replaygain_track_peak").and_then(Value::as_f64).filter(|p| p.is_finite() && *p > 0.0) {
        result["peak"] = json!(peak);
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_output_device_caps_the_preference() {
        assert_eq!(choose(27, &json!({})), 27);
        assert_eq!(choose(27, &json!({"max_rate": 192000, "max_bits": 24})), 27);
        assert_eq!(choose(27, &json!({"max_rate": 96000, "max_bits": 24})), 7);
        assert_eq!(choose(27, &json!({"max_rate": 48000, "max_bits": 24})), 6);
        assert_eq!(choose(27, &json!({"max_rate": 192000, "max_bits": 16})), 6);
        assert_eq!(choose(5, &json!({"max_rate": 192000})), 5);
        assert_eq!(choose(99, &json!({})), 27);
    }

    #[test]
    fn restrictions_and_normalization_are_read() {
        assert!(restricted(&json!({"restrictions": [{"code": "FormatRestrictedByFormatAvailability"}]})));
        assert!(!restricted(&json!({"restrictions": [{"code": "UserUserNotSubscribed"}]})));
        let value = normalization(&json!({"audio_info": {"replaygain_track_gain": -7.5, "replaygain_track_peak": 0.98}})).unwrap();
        assert_eq!((value["gain_db"].as_f64(), value["peak"].as_f64()), (Some(-7.5), Some(0.98)));
        assert!(normalization(&json!({"audio_info": {}})).is_none());
    }

    #[test]
    fn only_plain_https_addresses_are_handed_over() {
        assert!(usable("https://streaming-qobuz-std.akamaized.net/file?uid=1"));
        assert!(!usable("http://streaming-qobuz-std.akamaized.net/file"));
        assert!(!usable("https://user:pw@example.org/file"));
        assert!(settle("").is_err());
    }
}
