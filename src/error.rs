//! The failure every operation reports to the host.

use serde_json::{json, Value};

/// A JSON-RPC error: the message the host may show, its code and extra data.
#[derive(Debug, Clone)]
pub struct Failure {
    pub message: String,
    pub code: i64,
    pub data: Option<Value>,
}

impl Failure {
    pub fn new(message: impl Into<String>) -> Self {
        Failure { message: message.into(), code: -32000, data: None }
    }

    /// Invalid parameters.
    pub fn invalid(message: impl Into<String>) -> Self {
        Failure { code: -32602, ..Failure::new(message) }
    }

    /// A method this plugin does not implement.
    pub fn unknown() -> Self {
        Failure { code: -32601, ..Failure::new("Unknown plugin operation.") }
    }

    /// No account is connected, or its session ended.
    pub fn signed_out(message: impl Into<String>) -> Self {
        Failure { code: -32001, data: Some(json!({"terminal": true})), ..Failure::new(message) }
    }

    /// Records the HTTP status Qobuz answered with.
    pub fn status(mut self, status: u16) -> Self {
        let mut data = match self.data.take() { Some(Value::Object(map)) => map, _ => serde_json::Map::new() };
        data.insert("status".into(), json!(status));
        self.data = Some(Value::Object(data));
        self
    }

    pub fn to_json(&self) -> Value {
        let mut error = json!({"code": self.code, "message": self.message});
        if let Some(data) = &self.data {
            error["data"] = data.clone();
        }
        error
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub type Result<T> = std::result::Result<T, Failure>;
