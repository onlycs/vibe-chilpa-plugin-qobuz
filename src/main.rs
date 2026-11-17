//! A bounded concurrent JSON-RPC worker. Standard output belongs to the host.

use qobuz_plugin::service::Service;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Condvar, Mutex};

const WORKERS: usize = 8;
const IN_FLIGHT: usize = 32;
const MAX_LINE: usize = 4 * 1024 * 1024;

struct Slots {
    used: Mutex<usize>,
    freed: Condvar,
}

impl Slots {
    fn acquire(&self) {
        let mut used = self.used.lock().unwrap();
        while *used >= IN_FLIGHT {
            used = self.freed.wait(used).unwrap();
        }
        *used += 1;
    }

    fn release(&self) {
        *self.used.lock().unwrap() -= 1;
        self.freed.notify_one();
    }
}

fn env_dir(name: &str, fallback: &str) -> PathBuf {
    std::env::var_os(name).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(fallback))
}

fn call(service: &Service, output: &Mutex<std::io::Stdout>, message: &Value) {
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    let params = match message.get("params") { Some(Value::Null) | None => json!({}), Some(params) => params.clone() };
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| service.handle(method, &params)));
    let Some(id) = message.get("id") else { return };
    let line = match outcome {
        Ok(Ok(result)) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Ok(Err(failure)) => json!({"jsonrpc": "2.0", "id": id, "error": failure.to_json()}),
        Err(_) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": "The plugin could not complete this request. Try again."}}),
    };
    let mut stdout = output.lock().unwrap();
    let _ = writeln!(stdout, "{line}");
    let _ = stdout.flush();
}

fn main() {
    let service = Arc::new(Service::new(env_dir("CHILPA_PLUGIN_DATA_DIR", "/data"), env_dir("CHILPA_PLUGIN_CACHE_DIR", "/cache")));
    let output = Arc::new(Mutex::new(std::io::stdout()));
    let slots = Arc::new(Slots { used: Mutex::new(0), freed: Condvar::new() });
    let (sender, receiver) = mpsc::channel::<Value>();
    let receiver = Arc::new(Mutex::new(receiver));
    let workers: Vec<_> = (0..WORKERS).map(|index| {
        let (service, output, slots, receiver) = (service.clone(), output.clone(), slots.clone(), receiver.clone());
        std::thread::Builder::new().name(format!("rpc-{index}")).spawn(move || loop {
            let next = receiver.lock().unwrap().recv();
            let Ok(message) = next else { return };
            call(&service, &output, &message);
            slots.release();
        }).expect("worker threads start")
    }).collect();
    let stdin = std::io::stdin();
    let mut reader = stdin.lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if line.len() > MAX_LINE {
            continue;
        }
        let Ok(message) = serde_json::from_slice::<Value>(&line) else { continue };
        if !message.is_object() {
            continue;
        }
        slots.acquire();
        // `initialize` runs first and alone, so every later call sees its directories.
        if message.get("method").and_then(Value::as_str) == Some("initialize") {
            call(&service, &output, &message);
            slots.release();
        } else if sender.send(message).is_err() {
            slots.release();
            break;
        }
    }
    drop(sender);
    for worker in workers {
        let _ = worker.join();
    }
}
