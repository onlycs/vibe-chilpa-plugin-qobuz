//! Runs the plugin executable and speaks JSON-RPC to it, without network.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Plugin {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    serial: u64,
}

impl Plugin {
    fn start(data: &std::path::Path) -> Plugin {
        let mut child = Command::new(env!("CARGO_BIN_EXE_plugin"))
            .env_clear()
            .env("CHILPA_PLUGIN_DATA_DIR", data.join("data"))
            .env("CHILPA_PLUGIN_CACHE_DIR", data.join("cache"))
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
            .spawn().unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Plugin { child, input, output, serial: 0 }
    }

    fn send_raw(&mut self, line: &str) {
        writeln!(self.input, "{line}").unwrap();
        self.input.flush().unwrap();
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        self.serial += 1;
        let id = self.serial;
        self.send_raw(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string());
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        let answer: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(answer["id"], id);
        assert_eq!(answer["jsonrpc"], "2.0");
        answer
    }
}

#[test]
fn offline_protocol() {
    let dir = tempfile::tempdir().unwrap();
    let mut plugin = Plugin::start(dir.path());
    let data = dir.path().join("data");
    let cache = dir.path().join("cache");
    let init = plugin.call("initialize", json!({"protocol": 1, "playback_events": 1, "locale": "en",
        "host": {"name": "chilpa", "version": "test"}, "data_dir": data, "cache_dir": cache, "network": {"enabled": false}}));
    assert_eq!(init["result"]["protocol"], 1);
    let caps = &init["result"]["capabilities"];
    assert_eq!(caps["search"], true);
    assert_eq!(caps["library"], json!(["albums", "tracks", "artists", "playlists"]));
    assert!(caps.get("pages").is_none());

    // Lines that are not JSON objects are skipped.
    plugin.send_raw("not json");
    plugin.send_raw("[1,2]");

    let form = plugin.call("settings.open", json!({}));
    assert_eq!(form["result"]["status"]["phase"], "failed");
    assert_eq!(form["result"]["status"]["label"], "Offline");

    let search = plugin.call("search", json!({"text": "night drive", "limit": 20}));
    assert_eq!(search["error"]["code"], -32001);
    let empty = plugin.call("search", json!({"text": "  "}));
    assert_eq!(empty["result"]["albums"], json!([]));

    assert_eq!(plugin.call("link.identify", json!({"url": "https://example.org"}))["error"]["code"], -32601);
    assert_eq!(plugin.call("page.get", json!({"ref": "discover:home"}))["error"]["code"], -32601);
    assert_eq!(plugin.call("link.resolve", json!({"url": "https://example.org/album/1"}))["result"], json!({}));
    let link = plugin.call("link.resolve", json!({"url": "https://open.qobuz.com/album/abc123"}));
    assert_eq!(link["result"], json!({"kind": "album", "ref": "album:abc123"}));
    assert_eq!(plugin.call("track.resolve", json!({"ref": "album:1"}))["error"]["code"], -32602);
    assert_eq!(plugin.call("track.resolve", json!({"ref": "track:1"}))["error"]["code"], -32001);
    assert_eq!(plugin.call("chilpa_revoke", json!({}))["result"], json!({}));

    drop(plugin.input);
    assert!(plugin.child.wait().unwrap().success());
}

#[test]
fn a_stored_session_is_used_and_cleared_on_revoke() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("account.json"),
        json!({"user_auth_token": "t", "user_id": 1, "name": "Listener", "plan": "Studio", "subscriber": true}).to_string()).unwrap();
    let mut plugin = Plugin::start(dir.path());
    plugin.call("initialize", json!({"data_dir": data, "cache_dir": dir.path().join("cache"), "network": {"enabled": false}}));
    let form = plugin.call("settings.open", json!({}));
    assert_eq!(form["result"]["status"]["phase"], "ready");
    assert_eq!(form["result"]["status"]["description"], "Signed in as Listener (Studio)");
    let revision = form["result"]["revision"].clone();
    let form = plugin.call("settings.submit", json!({"revision": revision, "action": "quality_7", "values": {}}));
    assert!(form["result"]["form"]["actions"][1]["label"].as_str().unwrap().starts_with("• "));
    let stale = plugin.call("settings.submit", json!({"revision": revision, "action": "sign_out", "values": {}}));
    assert_eq!(stale["result"]["status"]["phase"], "ready", "a stale revision does nothing");
    // Signed in but offline: calls fail without reaching the network.
    assert_eq!(plugin.call("album.get", json!({"ref": "album:abc"}))["error"]["message"], "Chilpa is in offline mode.");
    plugin.call("chilpa_revoke", json!({}));
    assert!(!data.join("account.json").exists());
    assert!(data.join("preferences.json").exists());
    drop(plugin.input);
    assert!(plugin.child.wait().unwrap().success());
}
