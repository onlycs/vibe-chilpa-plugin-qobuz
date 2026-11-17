//! The JSON-RPC methods the host calls.

use crate::account::Account;
use crate::api::Api;
use crate::catalog;
use crate::error::{Failure, Result};
use crate::store::create_private_dir;
use crate::stream;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

pub struct Service {
    api: Arc<Api>,
    account: Account,
}

fn directory(params: &Value, key: &str) -> Option<PathBuf> {
    params.get(key).and_then(Value::as_str).filter(|p| !p.is_empty()).map(PathBuf::from)
}

impl Service {
    pub fn new(data_dir: PathBuf, cache_dir: PathBuf) -> Service {
        let api = Arc::new(Api::new(data_dir, cache_dir));
        let account = Account::new(api.clone());
        Service { api, account }
    }

    pub fn capabilities() -> Value {
        json!({"search": true, "home": true, "library": ["albums", "tracks", "artists", "playlists"],
            "favorites": true, "settings": true})
    }

    pub fn handle(&self, method: &str, params: &Value) -> Result<Value> {
        match method {
            "initialize" => {
                let data = directory(params, "data_dir");
                let cache = directory(params, "cache_dir");
                for dir in [&data, &cache].into_iter().flatten() {
                    let _ = create_private_dir(dir);
                }
                let online = params.get("network").and_then(|n| n.get("enabled")).and_then(Value::as_bool).unwrap_or(true);
                self.api.configure(data, cache, online);
                self.account.reset();
                if online {
                    // Reads the web player's identity ahead of the first request.
                    let api = self.api.clone();
                    std::thread::spawn(move || { let _ = api.bundle(); });
                }
                Ok(json!({"protocol": 1, "capabilities": Service::capabilities()}))
            }
            "settings.open" => Ok(self.account.open()),
            "settings.submit" => Ok(self.account.submit(params)),
            "chilpa_revoke" => {
                self.account.reset();
                self.api.sign_out();
                Ok(json!({}))
            }
            "search" => catalog::search(&self.api, params),
            "home" => catalog::home(&self.api),
            "library.list" => catalog::library(&self.api, params),
            "album.get" => catalog::album(&self.api, params),
            "playlist.get" => catalog::playlist(&self.api, params),
            "artist.get" => catalog::artist(&self.api, params),
            "track.get" => catalog::track(&self.api, params),
            "favorites.set" => catalog::set_favorite(&self.api, params),
            "link.resolve" => catalog::link(&self.api, params),
            "track.resolve" => stream::resolve(&self.api, params, self.account.quality()),
            _ => Err(Failure::unknown()),
        }
    }
}
