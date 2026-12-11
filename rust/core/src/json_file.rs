//! Estado pequeno do app em JSON (uso, alertas). Arquivo ruim = começa do zero. Mesmo formato do app Node.

use serde::{de::DeserializeOwned, Serialize};
use std::path::Path;

pub fn read_json<T: DeserializeOwned>(file: Option<&Path>, fallback: T) -> T {
    let Some(file) = file else { return fallback };
    std::fs::read_to_string(file)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(fallback)
}

pub fn write_json<T: Serialize>(file: Option<&Path>, obj: &T) {
    let Some(file) = file else { return };
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match serde_json::to_string(obj) {
        Ok(s) => {
            if let Err(e) = std::fs::write(file, s) {
                eprintln!("[state] não salvou {}: {e}", file.display());
            }
        }
        Err(e) => eprintln!("[state] não serializou {}: {e}", file.display()),
    }
}
