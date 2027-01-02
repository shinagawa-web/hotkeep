use std::sync::OnceLock;
use std::{fs, process};

pub const SETTING: &str = "pidfile";

pub static PATH: OnceLock<String> = OnceLock::new();

pub fn show() -> String {
    PATH.get().cloned().unwrap_or_default()
}

pub fn write() {
    let path = show();
    let written = (!path.is_empty()).then(|| fs::write(&path, format!("{}\n", process::id())));
    if let Some(Err(error)) = written {
        eprintln!("cannot write the number of the process to {path}: {error}");
    }
}

pub fn remove() {
    let _ = fs::remove_file(show());
}
