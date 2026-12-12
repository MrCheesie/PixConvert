//! Tiny JSON preferences file (`<app config>/settings.json`).
//!
//! One file, one flat object: it is easy to inspect, easy to extend, and it
//! never holds anything secret. Unknown keys are preserved on write.

use std::fs;
use std::path::PathBuf;

use serde_json::{Map, Value};
use tauri::{AppHandle, Manager, Runtime};

const FILE: &str = "settings.json";

/// Key that stores the selected background-removal backend.
pub const BG_BACKEND_KEY: &str = "bgBackend";

fn path<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|error| format!("Could not locate the settings directory: {}", error))?;
    Ok(dir.join(FILE))
}

fn read<R: Runtime>(app: &AppHandle<R>) -> Map<String, Value> {
    path(app)
        .ok()
        .and_then(|file| fs::read_to_string(file).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

/// Read one string preference, or `None` when it is missing or not a string.
pub fn get_string<R: Runtime>(app: &AppHandle<R>, key: &str) -> Option<String> {
    read(app)
        .get(key)
        .and_then(|value| value.as_str())
        .map(str::to_string)
}

/// Store one string preference, keeping the other keys untouched.
pub fn set_string<R: Runtime>(app: &AppHandle<R>, key: &str, value: &str) -> Result<(), String> {
    let file = path(app)?;
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create {}: {}", parent.display(), error))?;
    }

    let mut settings = read(app);
    settings.insert(key.to_string(), Value::String(value.to_string()));
    let text = serde_json::to_string_pretty(&Value::Object(settings))
        .map_err(|error| format!("Could not encode the settings: {}", error))?;
    fs::write(&file, text)
        .map_err(|error| format!("Could not write {}: {}", file.display(), error))?;
    Ok(())
}
