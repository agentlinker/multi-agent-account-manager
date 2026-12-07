use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::Mutex;

pub const INIT_JS: &str = include_str!("muse_web_diagnostics.js");
pub const READ_JS: &str = "JSON.stringify(window.__maamReadMuseWebDiagnostics?.() ?? [])";
const MAX_EVENTS: usize = 32;
const MAX_LOG_BYTES: u64 = 512 * 1024;
const LOG_NAME: &str = "muse-web-errors.jsonl";
static WRITE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Route {
  Pool { name: String },
  AccountProxy,
  System,
}

impl Route {
  pub fn pool(name: String) -> Self {
    let name = if name.chars().count() <= 96
      && name.chars().all(|ch| ch.is_alphanumeric() || " ._-()".contains(ch))
    {
      name
    } else {
      "[redacted]".to_string()
    };
    Self::Pool { name }
  }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
  Fetch,
  Xhr,
  Resource,
  Document,
  ErrorScreen,
}

#[derive(Deserialize)]
struct WebEvent {
  kind: Kind,
  method: String,
  status: u16,
  host: String,
  path: String,
  at_ms: u64,
}

#[derive(Serialize)]
struct Event {
  at_ms: u64,
  kind: Kind,
  method: Option<&'static str>,
  http_status: Option<u16>,
  origin: &'static str,
  endpoint: &'static str,
  path_id: Option<String>,
}

impl WebEvent {
  fn sanitize(self) -> Option<Event> {
    let http_status = (400..=599).contains(&self.status).then_some(self.status);
    if self.status != 0 && http_status.is_none() {
      return None;
    }
    let origin = match self.host.as_str() {
      "muse.ai" | "www.muse.ai" => "muse.ai",
      host if host.ends_with(".muse.ai") => "muse_subdomain",
      _ => "external",
    };
    // Emit only known public route names. Arbitrary paths can contain opaque credentials.
    let path = self.path.split(['?', '#']).next().unwrap_or_default();
    let exact = if origin == "muse.ai" {
      match path {
        "/" => Some("/"),
        "/api/auth/check" => Some("/api/auth/check"),
        "/api/auth/session" => Some("/api/auth/session"),
        "/api/profile" => Some("/api/profile"),
        "/api/client-version" => Some("/api/client-version"),
        "/api/billing/summary" => Some("/api/billing/summary"),
        "/api/hatch/vm/wake" => Some("/api/hatch/vm/wake"),
        "/api/hatch/lease-vm" => Some("/api/hatch/lease-vm"),
        "/api/hatch/token" => Some("/api/hatch/token"),
        "/api/hatch/noise-notary-token" => Some("/api/hatch/noise-notary-token"),
        "/api/chat" => Some("/api/chat"),
        "/api/messages" => Some("/api/messages"),
        _ => None,
      }
    } else {
      None
    };
    let endpoint = exact.unwrap_or_else(|| {
      if path.starts_with("/_next/static/") {
        "/_next/static/[redacted]"
      } else if path.starts_with("/api/") {
        "/api/[redacted]"
      } else {
        "/[redacted]"
      }
    });
    let path_id = exact.is_none().then(|| {
      let mut digest = Sha256::new();
      digest.update(self.host.as_bytes());
      digest.update(b"/");
      digest.update(path.as_bytes());
      let digest = digest.finalize();
      digest[..8].iter().map(|byte| format!("{byte:02x}")).collect::<String>()
    });
    let method = match self.method.as_str() {
      "GET" => Some("GET"),
      "HEAD" => Some("HEAD"),
      "POST" => Some("POST"),
      "PUT" => Some("PUT"),
      "PATCH" => Some("PATCH"),
      "DELETE" => Some("DELETE"),
      "OPTIONS" => Some("OPTIONS"),
      _ => None,
    };
    Some(Event { at_ms: self.at_ms, kind: self.kind, method, http_status, origin, endpoint, path_id })
  }
}

pub fn append(dir: &Path, route: &Route, payload: serde_json::Value) -> io::Result<()> {
  let Some(entries) = payload.as_array() else { return Ok(()) };
  let events: Vec<_> = entries
    .iter()
    .take(MAX_EVENTS)
    .filter_map(|entry| WebEvent::deserialize(entry).ok()?.sanitize())
    .collect();
  if events.is_empty() {
    return Ok(());
  }
  let mut line = serde_json::to_vec(&serde_json::json!({ "route": route, "events": events }))?;
  line.push(b'\n');
  let _guard = WRITE_LOCK.lock().map_err(|_| io::Error::other("Muse log lock poisoned"))?;
  let path = dir.join(LOG_NAME);
  if fs::metadata(&path).is_ok_and(|m| m.len() + line.len() as u64 > MAX_LOG_BYTES) {
    fs::rename(&path, dir.join(format!("{LOG_NAME}.1")))?;
  }
  let mut options = OpenOptions::new();
  options.create(true).append(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
  }
  options.open(path)?.write_all(&line)
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  #[test]
  fn persists_only_safe_fields_and_reports_503_with_the_pool() {
    let dir = std::env::temp_dir().join(format!("muse-web-diagnostics-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&dir).unwrap();
    let payload = json!([
      { "kind": "fetch", "method": "GET", "status": 503, "at_ms": 100,
        "host": "muse.ai", "path": "/api/auth/check?key=query-secret#fragment-secret",
        "headers": { "Cookie": "session=cookie-secret", "Authorization": "Bearer header-secret" },
        "body": "body-secret", "error": "error-secret" },
      { "kind": "resource", "method": "GET", "status": 0, "at_ms": 101,
        "host": "subdomain-secret.muse.ai", "path": "/_next/static/chunks/opaque-secret.js" },
      { "kind": "error_screen", "method": "", "status": 0, "at_ms": 102,
        "host": "muse.ai", "path": "/" },
      { "kind": "fetch", "method": "GET", "status": 200, "at_ms": 103,
        "host": "muse.ai", "path": "/" }
    ]);
    append(&dir, &Route::pool("Example Pool".into()), payload).unwrap();
    let log = fs::read_to_string(dir.join(LOG_NAME)).unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(!log.contains("secret"), "{log}");
    let entry: serde_json::Value = serde_json::from_str(&log).unwrap();
    assert_eq!(entry["route"], json!({"mode": "pool", "name": "Example Pool"}));
    assert_eq!(entry["events"].as_array().unwrap().len(), 3);
    assert_eq!(entry["events"][0]["endpoint"], "/api/auth/check");
    assert_eq!(entry["events"][0]["http_status"], 503);
    assert_eq!(entry["events"][1]["endpoint"], "/_next/static/[redacted]");
    assert_eq!(entry["events"][1]["path_id"].as_str().unwrap().len(), 16);
    assert!(entry["events"][1]["http_status"].is_null());
    assert_eq!(entry["events"][2]["kind"], "error_screen");
  }
}
