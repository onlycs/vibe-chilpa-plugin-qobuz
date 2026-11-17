//! The Qobuz API client: application identity, request signing, the session.

use crate::bundle::{self, Bundle};
use crate::error::{Failure, Result};
use crate::store;
use md5::{Digest, Md5};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const BASE: &str = "https://www.qobuz.com/api.json/0.2";
pub const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:120.0) Gecko/20100101 Firefox/120.0";
/// A track QBZ uses to tell which bundle secret Qobuz accepts.
const TEST_TRACK: u64 = 5966783;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(25);

pub const SIGNED_OUT: &str = "Sign in to Qobuz in this plugin's settings.";
pub const EXPIRED: &str = "Your Qobuz session ended. Sign in again in this plugin's settings.";
pub const OFFLINE: &str = "Chilpa is in offline mode.";

/// The signed-in account, as stored in `account.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub token: String,
    pub user_id: u64,
    pub name: String,
    pub plan: String,
    /// False for a Qobuz member without a streaming subscription.
    pub subscriber: bool,
}

impl Session {
    pub fn to_json(&self) -> Value {
        json!({"user_auth_token": self.token, "user_id": self.user_id, "name": self.name,
            "plan": self.plan, "subscriber": self.subscriber})
    }

    pub fn from_json(value: &Value) -> Option<Session> {
        let token = value.get("user_auth_token")?.as_str().filter(|t| !t.is_empty())?.to_string();
        let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or("").to_string();
        Some(Session { token, user_id: value.get("user_id").and_then(Value::as_u64).unwrap_or(0), name: text("name"),
            plan: text("plan"), subscriber: value.get("subscriber").and_then(Value::as_bool).unwrap_or(true) })
    }

    /// Reads the `/user/login` answer.
    pub fn from_login(token: &str, reply: &Value) -> Option<Session> {
        let user = reply.get("user")?;
        let user_id = user.get("id").and_then(Value::as_u64)?;
        let name = [user.get("display_name"), user.get("login")].into_iter().flatten()
            .filter_map(Value::as_str).find(|s| !s.is_empty()).unwrap_or("").to_string();
        let parameters = user.get("credential").and_then(|c| c.get("parameters")).and_then(Value::as_object)
            .filter(|p| !p.is_empty());
        let plan = match parameters {
            Some(p) => p.get("short_label").and_then(Value::as_str).unwrap_or("Subscriber").to_string(),
            None => "Member".to_string(),
        };
        let token = reply.get("user_auth_token").and_then(Value::as_str).filter(|t| !t.is_empty()).unwrap_or(token);
        Some(Session { token: token.to_string(), user_id, name, plan, subscriber: parameters.is_some() })
    }
}

pub fn timestamp() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// MD5 of the method name, the parameters sorted by key and joined without
/// separators, the timestamp and the secret.
pub fn sign(method: &str, params: &[(&str, String)], ts: u64, secret: &str) -> String {
    let mut sorted: Vec<&(&str, String)> = params.iter().collect();
    sorted.sort_by_key(|(key, _)| *key);
    let joined: String = sorted.iter().map(|(key, value)| format!("{key}{value}")).collect();
    let mut hasher = Md5::new();
    hasher.update(format!("{method}{joined}{ts}{secret}").as_bytes());
    format!("{:x}", hasher.finalize())
}

/// `/album/get` signs as `albumget`.
pub fn method_name(path: &str) -> String {
    path.replace('/', "")
}

/// How a request is signed.
pub enum Signing<'a> {
    /// Over the parameters it sends.
    Params,
    /// Over these parameters instead.
    Over(&'a [(&'a str, String)]),
}

pub struct Api {
    http: reqwest::blocking::Client,
    data_dir: RwLock<PathBuf>,
    cache_dir: RwLock<PathBuf>,
    bundle: Mutex<Option<Bundle>>,
    loading: Mutex<()>,
    session: RwLock<Option<Session>>,
    online: AtomicBool,
}

impl Api {
    pub fn new(data_dir: PathBuf, cache_dir: PathBuf) -> Api {
        let http = reqwest::blocking::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(Duration::from_secs(10))
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()
            .expect("HTTP client");
        let api = Api { http, data_dir: RwLock::new(data_dir), cache_dir: RwLock::new(cache_dir), bundle: Mutex::new(None),
            loading: Mutex::new(()), session: RwLock::new(None), online: AtomicBool::new(true) };
        api.load_session();
        api
    }

    /// Applies the directories and network state `initialize` supplies.
    pub fn configure(&self, data_dir: Option<PathBuf>, cache_dir: Option<PathBuf>, online: bool) {
        if let Some(dir) = data_dir {
            *self.data_dir.write().unwrap() = dir;
        }
        if let Some(dir) = cache_dir {
            *self.cache_dir.write().unwrap() = dir;
        }
        self.online.store(online, Ordering::SeqCst);
        *self.bundle.lock().unwrap() = None;
        self.load_session();
    }

    pub fn data_dir(&self) -> PathBuf {
        self.data_dir.read().unwrap().clone()
    }

    fn account_path(&self) -> PathBuf {
        self.data_dir().join("account.json")
    }

    fn bundle_path(&self) -> PathBuf {
        self.cache_dir.read().unwrap().join("bundle.json")
    }

    fn load_session(&self) {
        *self.session.write().unwrap() = store::read(&self.account_path()).as_ref().and_then(Session::from_json);
    }

    pub fn is_online(&self) -> bool {
        self.online.load(Ordering::SeqCst)
    }

    pub fn http(&self) -> &reqwest::blocking::Client {
        &self.http
    }

    pub fn session(&self) -> Option<Session> {
        self.session.read().unwrap().clone()
    }

    fn token(&self) -> Result<String> {
        self.session().map(|s| s.token).ok_or_else(|| Failure::signed_out(SIGNED_OUT))
    }

    pub fn require_session(&self) -> Result<Session> {
        self.session().ok_or_else(|| Failure::signed_out(SIGNED_OUT))
    }

    pub fn accept(&self, session: Session) -> Result<()> {
        store::save(&self.account_path(), &session.to_json())
            .map_err(|_| Failure::new("The Qobuz sign-in could not be saved in the plugin's data."))?;
        *self.session.write().unwrap() = Some(session);
        Ok(())
    }

    pub fn sign_out(&self) {
        store::remove(&self.account_path());
        *self.session.write().unwrap() = None;
    }

    fn check_online(&self) -> Result<()> {
        if self.is_online() { Ok(()) } else { Err(Failure::new(OFFLINE)) }
    }

    /// The application identity, from memory, the cache or the web player.
    pub fn bundle(&self) -> Result<Bundle> {
        if let Some(bundle) = self.bundle.lock().unwrap().clone() {
            return Ok(bundle);
        }
        let _single = self.loading.lock().unwrap();
        if let Some(bundle) = self.bundle.lock().unwrap().clone() {
            return Ok(bundle);
        }
        if let Some(bundle) = store::read(&self.bundle_path()).as_ref().and_then(Bundle::from_json) {
            *self.bundle.lock().unwrap() = Some(bundle.clone());
            return Ok(bundle);
        }
        self.fetch_bundle()
    }

    pub fn bundle_ready(&self) -> bool {
        self.bundle.lock().unwrap().is_some()
    }

    fn fetch_bundle(&self) -> Result<Bundle> {
        self.check_online()?;
        let bundle = bundle::fetch(&self.http)?;
        let _ = store::save(&self.bundle_path(), &bundle.to_json());
        *self.bundle.lock().unwrap() = Some(bundle.clone());
        Ok(bundle)
    }

    /// The application id and the secret Qobuz accepts. Candidates are tested
    /// once; when none works the bundle is read again, since Qobuz rotates it.
    pub fn signer(&self) -> Result<(String, String)> {
        let mut bundle = self.bundle()?;
        for attempt in 0..2 {
            if let Some(secret) = &bundle.validated {
                return Ok((bundle.app_id.clone(), secret.clone()));
            }
            for secret in &bundle.secrets {
                if self.secret_works(&bundle.app_id, secret)? {
                    let mut validated = bundle.clone();
                    validated.validated = Some(secret.clone());
                    let _ = store::save(&self.bundle_path(), &validated.to_json());
                    *self.bundle.lock().unwrap() = Some(validated.clone());
                    return Ok((validated.app_id, secret.clone()));
                }
            }
            if attempt == 0 {
                let _single = self.loading.lock().unwrap();
                bundle = self.fetch_bundle()?;
            }
        }
        Err(Failure::new("Qobuz no longer accepts the web player's identity; this plugin needs an update."))
    }

    fn secret_works(&self, app_id: &str, secret: &str) -> Result<bool> {
        self.check_online()?;
        let ts = timestamp();
        let params = file_url_params(TEST_TRACK, 5);
        let mut query = params.clone();
        query.push(("request_ts", ts.to_string()));
        query.push(("request_sig", sign("trackgetFileUrl", &params, ts, secret)));
        let mut request = self.http.get(format!("{BASE}/track/getFileUrl")).header("X-App-Id", app_id).query(&query);
        if let Ok(token) = self.token() {
            request = request.header("X-User-Auth-Token", token);
        }
        let response = request.send().map_err(|_| Failure::new("Qobuz could not be reached. Check the connection and try again."))?;
        Ok(response.status().as_u16() != 400)
    }

    /// A signed, authenticated GET.
    pub fn get(&self, path: &str, params: &[(&str, String)]) -> Result<Value> {
        self.get_with(path, params, Signing::Params)
    }

    pub fn get_with(&self, path: &str, params: &[(&str, String)], signing: Signing) -> Result<Value> {
        let (status, body) = self.get_raw(path, params, signing)?;
        decode(status, &body)
    }

    /// The status and body, for callers that read the status themselves.
    pub fn get_raw(&self, path: &str, params: &[(&str, String)], signing: Signing) -> Result<(u16, Value)> {
        let token = self.token()?;
        self.check_online()?;
        let (app_id, secret) = self.signer()?;
        let ts = timestamp();
        let signed = match signing { Signing::Params => params, Signing::Over(over) => over };
        let mut query: Vec<(&str, String)> = params.to_vec();
        query.push(("request_ts", ts.to_string()));
        query.push(("request_sig", sign(&method_name(path), signed, ts, &secret)));
        let response = self.http.get(format!("{BASE}{path}")).header("X-App-Id", app_id)
            .header("X-User-Auth-Token", token).query(&query).send()
            .map_err(|error| if error.is_timeout() { Failure::new("Qobuz took too long to answer.") }
                else { Failure::new("Qobuz could not be reached. Check the connection and try again.") })?;
        let status = response.status().as_u16();
        let body = response.text().ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null);
        if status == 401 {
            return Err(Failure::signed_out(EXPIRED).status(401));
        }
        Ok((status, body))
    }

    /// Exchanges the code the sign-in page returned for a session.
    pub fn exchange_code(&self, code: &str) -> Result<Session> {
        self.check_online()?;
        let bundle = self.bundle()?;
        let private_key = bundle.private_key.clone()
            .ok_or_else(|| Failure::new("The Qobuz web player changed; this plugin needs an update."))?;
        let unreachable = |_| Failure::new("Qobuz could not be reached. Check the connection and try again.");
        let response = self.http.get(format!("{BASE}/oauth/callback")).header("X-App-Id", &bundle.app_id)
            .query(&[("code", code), ("private_key", &private_key), ("app_id", &bundle.app_id)]).send().map_err(unreachable)?;
        if !response.status().is_success() {
            return Err(Failure::new("Qobuz did not accept this sign-in. A sign-in works once and only for a few minutes: open the sign-in page again.")
                .status(response.status().as_u16()));
        }
        let reply: Value = response.text().ok().and_then(|t| serde_json::from_str(&t).ok()).ok_or(()).map_err(|_| Failure::new("Qobuz answered the sign-in unexpectedly."))?;
        let token = reply.get("token").and_then(Value::as_str).filter(|t| !t.is_empty())
            .ok_or_else(|| Failure::new("Qobuz answered the sign-in unexpectedly."))?.to_string();
        self.login_with_token(&bundle.app_id, &token)
    }

    fn login_with_token(&self, app_id: &str, token: &str) -> Result<Session> {
        let response = self.http.post(format!("{BASE}/user/login")).header("X-App-Id", app_id)
            .header("X-User-Auth-Token", token).header("Content-Type", "text/plain;charset=UTF-8").body("extra=partner").send()
            .map_err(|_| Failure::new("Qobuz could not be reached. Check the connection and try again."))?;
        let status = response.status().as_u16();
        if status == 401 {
            return Err(Failure::new("Qobuz did not accept this sign-in. Open the sign-in page again.").status(401));
        }
        if status != 200 {
            return Err(Failure::new("Qobuz could not complete the sign-in. Try again in a moment.").status(status));
        }
        let reply: Value = response.text().ok().and_then(|t| serde_json::from_str(&t).ok()).ok_or(()).map_err(|_| Failure::new("Qobuz answered the sign-in unexpectedly."))?;
        Session::from_login(token, &reply).ok_or_else(|| Failure::new("Qobuz answered the sign-in unexpectedly."))
    }
}

/// The parameters of `track/getFileUrl`; `intent` is part of the signature.
pub fn file_url_params(track_id: u64, format_id: u32) -> Vec<(&'static str, String)> {
    vec![("format_id", format_id.to_string()), ("intent", "stream".to_string()), ("track_id", track_id.to_string())]
}

/// Turns a Qobuz answer into its JSON or a short failure.
pub fn decode(status: u16, body: &Value) -> Result<Value> {
    match status {
        200..=299 => Ok(body.clone()),
        401 => Err(Failure::signed_out(EXPIRED).status(401)),
        403 => Err(Failure::new("Qobuz refused this request for your account.").status(403)),
        404 => Err(Failure::new("Qobuz does not have this item.").status(404)),
        429 => {
            let mut failure = Failure::new("Qobuz is limiting requests. Try again in a moment.").status(429);
            if let Some(Value::Object(data)) = failure.data.as_mut() {
                data.insert("retry_after_ms".into(), json!(30_000));
            }
            Err(failure)
        }
        _ => {
            // Qobuz's own message is short and has no account data in it.
            let message = body.get("message").and_then(Value::as_str).filter(|m| !m.is_empty() && m.len() < 200)
                .map(|m| format!("Qobuz: {m}")).unwrap_or_else(|| "Qobuz could not complete this request.".to_string());
            Err(Failure::new(message).status(status))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_sort_parameters_and_include_the_method() {
        let params = vec![("track_id", "123".to_string()), ("format_id", "27".to_string()), ("intent", "stream".to_string())];
        let mut hasher = Md5::new();
        hasher.update(b"trackgetFileUrlformat_id27intentstreamtrack_id1231700000000secret");
        assert_eq!(sign("trackgetFileUrl", &params, 1_700_000_000, "secret"), format!("{:x}", hasher.finalize()));
        assert_eq!(sign("trackgetFileUrl", &file_url_params(123, 27), 1_700_000_000, "secret"),
            sign("trackgetFileUrl", &params, 1_700_000_000, "secret"));
        assert_eq!(method_name("/favorite/getUserFavorites"), "favoritegetUserFavorites");
    }

    #[test]
    fn a_member_without_a_subscription_is_a_valid_session() {
        let reply = json!({"user_auth_token": "t2", "user": {"id": 7, "login": "someone", "credential": {"parameters": null}}});
        let session = Session::from_login("t1", &reply).unwrap();
        assert_eq!((session.token.as_str(), session.user_id, session.name.as_str()), ("t2", 7, "someone"));
        assert_eq!(session.plan, "Member");
        assert!(!session.subscriber);
        let reply = json!({"user": {"id": 7, "display_name": "Name", "credential": {"parameters": {"short_label": "Studio"}}}});
        let session = Session::from_login("t1", &reply).unwrap();
        assert_eq!((session.token.as_str(), session.plan.as_str(), session.subscriber), ("t1", "Studio", true));
        assert_eq!(Session::from_json(&session.to_json()).unwrap(), session);
        assert!(Session::from_login("t", &json!({"user": {}})).is_none());
    }

    #[test]
    fn statuses_become_short_failures() {
        assert_eq!(decode(200, &json!({"a": 1})).unwrap()["a"], 1);
        assert_eq!(decode(401, &Value::Null).unwrap_err().code, -32001);
        assert_eq!(decode(404, &Value::Null).unwrap_err().data.unwrap()["status"], 404);
        assert_eq!(decode(429, &Value::Null).unwrap_err().data.unwrap()["retry_after_ms"], 30_000);
        assert_eq!(decode(400, &json!({"message": "Invalid argument"})).unwrap_err().message, "Qobuz: Invalid argument");
    }

    #[test]
    fn signed_out_requests_fail_before_the_network() {
        let dir = tempfile::tempdir().unwrap();
        let api = Api::new(dir.path().join("data"), dir.path().join("cache"));
        assert_eq!(api.get("/album/get", &[]).unwrap_err().code, -32001);
        api.configure(None, None, false);
        assert_eq!(api.bundle().unwrap_err().message, OFFLINE);
    }
}
