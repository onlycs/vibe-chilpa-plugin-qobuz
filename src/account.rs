//! Sign-in and playback quality, as the plugin's settings page.
//!
//! The sign-in is Qobuz's browser OAuth, as QBZ does it: the page returns to
//! `http://localhost:<port>/<nonce>` with a one-time code, which a listener
//! in this process receives and exchanges for a session. When the browser
//! runs elsewhere, the address it ended on can be pasted instead. The
//! password never reaches the plugin; the session token is kept in
//! `account.json` in the plugin's private data directory.

use crate::api::Api;
use crate::error::{Failure, Result};
use crate::store;
use crate::stream::{label, FORMATS};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const LIFETIME: Duration = Duration::from_secs(30 * 60);
/// How long the settings page waits for the web player's identity.
const IDENTITY_WAIT: Duration = Duration::from_secs(10);

struct Pending {
    url: String,
    nonce: String,
    expires: Instant,
    stop: Arc<AtomicBool>,
    /// The listener's last outcome, shown on the next page.
    outcome: Arc<Mutex<Option<String>>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

struct Wizard {
    pending: Option<Pending>,
    revision: u64,
}

pub struct Account {
    api: Arc<Api>,
    wizard: Mutex<Wizard>,
}

fn nonce() -> String {
    (0..24).map(|_| format!("{:02x}", rand::random::<u8>())).collect()
}

/// The code in a pasted return address, or a bare code. A pasted address
/// whose path carries a different nonce belongs to another attempt.
pub fn code_from_paste(input: &str, expected_nonce: &str) -> Option<String> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    if !input.contains('?') {
        return (!input.contains("://") && !input.contains('/') && input.len() <= 512).then(|| input.to_string());
    }
    let parsed = url::Url::parse(input)
        .or_else(|_| url::Url::parse(&format!("http://localhost/{}", input.trim_start_matches('/'))))
        .ok()?;
    let segment = parsed.path().trim_matches('/');
    if !segment.is_empty() && !expected_nonce.is_empty() && segment != expected_nonce {
        return None;
    }
    code_from_query(&parsed)
}

fn code_from_query(parsed: &url::Url) -> Option<String> {
    let mut plain = None;
    let mut preferred = None;
    for (name, value) in parsed.query_pairs() {
        match name.as_ref() {
            "code_autorisation" if !value.is_empty() => preferred = Some(value.into_owned()),
            "code" if !value.is_empty() => plain = Some(value.into_owned()),
            _ => {}
        }
    }
    preferred.or(plain)
}

fn page(status: &str, title: &str, body: &str) -> Vec<u8> {
    let html = format!("<!doctype html><meta charset=utf-8><title>{title}</title>\
        <body style=\"font-family:sans-serif;max-width:32em;margin:4em auto\"><h1>{title}</h1><p>{body}</p></body>");
    format!("HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{html}",
        html.len()).into_bytes()
}

/// Answers one browser request. Returns true once the sign-in is done.
fn serve(api: &Api, mut stream: TcpStream, nonce: &str, outcome: &Mutex<Option<String>>) -> bool {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    if BufReader::new(&stream).take(8192).read_line(&mut line).is_err() {
        return false;
    }
    let target = line.split_whitespace().nth(1).unwrap_or("");
    let Ok(parsed) = url::Url::parse(&format!("http://localhost{target}")) else {
        let _ = stream.write_all(&page("400 Bad Request", "Not found", ""));
        return false;
    };
    if parsed.path().trim_matches('/') != nonce {
        let _ = stream.write_all(&page("404 Not Found", "Not found", "This address is not part of the Qobuz sign-in."));
        return false;
    }
    let Some(code) = code_from_query(&parsed) else {
        let _ = stream.write_all(&page("400 Bad Request", "Sign-in not finished",
            "Qobuz did not return a sign-in code. Go back to Chilpa and open the sign-in page again."));
        return false;
    };
    match api.exchange_code(&code).and_then(|session| api.accept(session)) {
        Ok(()) => {
            *outcome.lock().unwrap() = None;
            let _ = stream.write_all(&page("200 OK", "Signed in to Qobuz", "You can close this tab and return to Chilpa."));
            true
        }
        Err(failure) => {
            *outcome.lock().unwrap() = Some(failure.message.clone());
            let _ = stream.write_all(&page("200 OK", "Sign-in failed", &failure.message));
            false
        }
    }
}

fn listen(api: Arc<Api>, listener: TcpListener, nonce: String, stop: Arc<AtomicBool>, outcome: Arc<Mutex<Option<String>>>) {
    let deadline = Instant::now() + LIFETIME;
    let _ = listener.set_nonblocking(true);
    while !stop.load(Ordering::SeqCst) && Instant::now() < deadline {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                if serve(&api, stream, &nonce, &outcome) {
                    return;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(200)),
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

fn wait_for_identity(api: &Arc<Api>) -> Result<String> {
    if api.bundle_ready() {
        return api.bundle().map(|bundle| bundle.app_id);
    }
    // The first read of the web player's bundle can take longer than the
    // settings page may wait; it goes on in the background.
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker = api.clone();
    std::thread::spawn(move || { let _ = sender.send(worker.bundle().map(|bundle| bundle.app_id)); });
    receiver.recv_timeout(IDENTITY_WAIT).unwrap_or_else(|_| Err(Failure::new("Still connecting to Qobuz. Select Refresh in a few seconds.")))
}

impl Account {
    pub fn new(api: Arc<Api>) -> Account {
        Account { api, wizard: Mutex::new(Wizard { pending: None, revision: 1 }) }
    }

    fn preferences_path(&self) -> std::path::PathBuf {
        self.api.data_dir().join("preferences.json")
    }

    /// The preferred Qobuz format id.
    pub fn quality(&self) -> u32 {
        store::read(&self.preferences_path()).and_then(|p| p.get("format_id").and_then(Value::as_u64))
            .map(|f| f as u32).filter(|f| FORMATS.contains(f)).unwrap_or(27)
    }

    pub fn reset(&self) {
        self.wizard.lock().unwrap().pending = None;
    }

    fn start(&self) -> Result<Pending> {
        let app_id = wait_for_identity(&self.api)?;
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|_| Failure::new("The plugin could not prepare the sign-in. Try again."))?;
        let port = listener.local_addr().map_err(|_| Failure::new("The plugin could not prepare the sign-in. Try again."))?.port();
        let nonce = nonce();
        let redirect = format!("http://localhost:{port}/{nonce}");
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("ext_app_id", &app_id).append_pair("redirect_url", &redirect).finish();
        let stop = Arc::new(AtomicBool::new(false));
        let outcome = Arc::new(Mutex::new(None));
        let (api, listen_nonce, listen_stop, listen_outcome) = (self.api.clone(), nonce.clone(), stop.clone(), outcome.clone());
        std::thread::Builder::new().name("oauth".into())
            .spawn(move || listen(api, listener, listen_nonce, listen_stop, listen_outcome))
            .map_err(|_| Failure::new("The plugin could not prepare the sign-in. Try again."))?;
        Ok(Pending { url: format!("https://www.qobuz.com/signin/oauth?{query}"), nonce, expires: Instant::now() + LIFETIME, stop, outcome })
    }

    pub fn open(&self) -> Value {
        let mut wizard = self.wizard.lock().unwrap();
        self.render(&mut wizard, None)
    }

    pub fn submit(&self, params: &Value) -> Value {
        let mut wizard = self.wizard.lock().unwrap();
        let sent = match params.get("revision") { Some(Value::String(s)) => s.clone(), Some(Value::Number(n)) => n.to_string(), _ => String::new() };
        if sent != wizard.revision.to_string() {
            return self.render(&mut wizard, Some("Settings changed. Look again before trying once more.".into()));
        }
        wizard.revision += 1;
        let action = params.get("action").and_then(Value::as_str).unwrap_or("");
        match self.apply(&mut wizard, action, params.get("values").unwrap_or(&Value::Null)) {
            Ok(()) => self.render(&mut wizard, None),
            Err(failure) => self.render(&mut wizard, Some(failure.message)),
        }
    }

    fn apply(&self, wizard: &mut Wizard, action: &str, values: &Value) -> Result<()> {
        match action {
            "check" => Ok(()),
            "finish" => {
                let pasted = values.get("redirect_url").and_then(Value::as_str).unwrap_or("");
                let nonce = wizard.pending.as_ref().map(|p| p.nonce.clone()).unwrap_or_default();
                let code = code_from_paste(pasted, &nonce).ok_or_else(|| Failure::invalid(
                    "Paste the whole address the browser shows after signing in, starting with http://localhost."))?;
                let session = self.api.exchange_code(&code)?;
                self.api.accept(session)?;
                wizard.pending = None;
                Ok(())
            }
            "restart" => {
                wizard.pending = None;
                Ok(())
            }
            "sign_out" => {
                wizard.pending = None;
                self.api.sign_out();
                Ok(())
            }
            quality if quality.starts_with("quality_") => {
                let format: u32 = quality["quality_".len()..].parse().map_err(|_| Failure::invalid("Unknown quality."))?;
                if !FORMATS.contains(&format) {
                    return Err(Failure::invalid("Unknown quality."));
                }
                store::save(&self.preferences_path(), &json!({"format_id": format}))
                    .map_err(|_| Failure::new("The preference could not be saved."))
            }
            _ => Err(Failure::invalid("Unknown settings action.")),
        }
    }

    fn render(&self, wizard: &mut Wizard, notice: Option<String>) -> Value {
        let mut notices: Vec<String> = notice.into_iter().collect();
        let revision = wizard.revision.to_string();
        if let Some(session) = self.api.session() {
            wizard.pending = None;
            let chosen = self.quality();
            let mut content = vec![json!({"text": "Streaming quality. Chilpa also limits it to what the output device plays, and each track plays in the best format Qobuz has up to that."})];
            if !session.subscriber {
                content.insert(0, json!({"text": "This account has no Qobuz streaming subscription, so Qobuz only plays previews."}));
            }
            let mut actions: Vec<Value> = FORMATS.iter().map(|format| json!({"key": format!("quality_{format}"),
                "label": format!("{}{}", if *format == chosen { "• " } else { "" }, label(*format)), "fields": []})).collect();
            actions.push(json!({"key": "sign_out", "label": "Sign out", "fields": []}));
            let who = if session.name.is_empty() { session.plan.clone() } else { format!("{} ({})", session.name, session.plan) };
            return json!({"revision": revision, "notices": notices,
                "status": {"phase": "ready", "label": "Connected to Qobuz", "description": format!("Signed in as {who}")},
                "content": content, "form": {"fields": [], "actions": actions}, "values": {}, "links": []});
        }
        if !self.api.is_online() {
            return json!({"revision": revision, "notices": notices,
                "status": {"phase": "failed", "label": "Offline", "description": "Chilpa is in offline mode. Sign in to Qobuz once it is online."},
                "content": [], "form": {"fields": [], "actions": []}, "values": {}, "links": []});
        }
        if wizard.pending.as_ref().is_some_and(|p| Instant::now() >= p.expires || p.stop.load(Ordering::SeqCst)) {
            wizard.pending = None;
        }
        if let Some(message) = wizard.pending.as_ref().and_then(|p| p.outcome.lock().unwrap().take()) {
            notices.push(message);
        }
        if wizard.pending.is_none() {
            match self.start() {
                Ok(pending) => wizard.pending = Some(pending),
                Err(failure) => {
                    return json!({"revision": revision, "notices": notices,
                        "status": {"phase": "running", "label": "Connecting to Qobuz", "description": failure.message},
                        "content": [], "form": {"fields": [], "actions": [{"key": "check", "label": "Refresh", "fields": []}]},
                        "values": {}, "links": []});
                }
            }
        }
        let url = wizard.pending.as_ref().map(|p| p.url.clone()).unwrap_or_default();
        json!({"revision": revision, "notices": notices,
            "status": {"phase": "pending", "label": "Sign in to Qobuz",
                "description": "A Qobuz subscription is needed to play full tracks. Your password stays in the browser."},
            "content": [
                {"text": "1. Select Open Qobuz sign-in and sign in. The browser then shows a page that says you can return to Chilpa."},
                {"text": "2. Come back here and select Check sign-in."},
                {"text": "If the browser runs on another computer, its last page will not load. Copy that page's whole address (it starts with http://localhost), paste it below and select Finish sign-in."}
            ],
            "links": [{"label": "Open Qobuz sign-in", "url": url, "primary": true}],
            "form": {
                "fields": [{"key": "redirect_url", "label": "Address of the last page (only if needed)", "control": {"type": "text"}}],
                "actions": [
                    {"key": "check", "label": "Check sign-in", "fields": []},
                    {"key": "finish", "label": "Finish sign-in", "fields": ["redirect_url"]},
                    {"key": "restart", "label": "New sign-in page", "fields": []}
                ]
            },
            "values": {"redirect_url": ""}})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_addresses_and_bare_codes_yield_the_code() {
        assert_eq!(code_from_paste("http://localhost:4000/abc?code=XYZ", "abc").as_deref(), Some("XYZ"));
        assert_eq!(code_from_paste("http://localhost:4000/abc?code=a&code_autorisation=b", "abc").as_deref(), Some("b"));
        assert_eq!(code_from_paste("http://localhost:4000/?code=XYZ", "abc").as_deref(), Some("XYZ"));
        assert_eq!(code_from_paste("http://localhost:4000/other?code=XYZ", "abc"), None);
        assert_eq!(code_from_paste("  bare-code  ", "abc").as_deref(), Some("bare-code"));
        assert_eq!(code_from_paste("http://localhost:4000/abc", "abc"), None);
        assert_eq!(code_from_paste("", "abc"), None);
        assert_eq!(code_from_paste("http://localhost:4000/abc?code=x%2Fy", "abc").as_deref(), Some("x/y"));
    }
}
