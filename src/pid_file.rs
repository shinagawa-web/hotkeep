use std::sync::OnceLock;
use std::{fs, process};

use crate::log_file;

pub const SETTING: &str = "pidfile";

pub static PATH: OnceLock<String> = OnceLock::new();

pub fn show() -> String {
    PATH.get().cloned().unwrap_or_default()
}

pub fn write() {
    let path = show();
    let written = (!path.is_empty()).then(|| fs::write(&path, format!("{}\n", process::id())));
    if let Some(Err(error)) = written {
        let line = format!("cannot write the number of the process to {path}: {error}");
        log_file::write(log_file::WARNING, &line);
    }
}

pub fn remove() {
    let _ = fs::remove_file(show());
}
