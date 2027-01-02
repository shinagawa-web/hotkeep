use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::sync::OnceLock;

pub const SETTING: &str = "logfile";

pub static PATH: OnceLock<String> = OnceLock::new();

pub fn show() -> String {
    PATH.get().cloned().unwrap_or_default()
}

fn open(path: &str) -> io::Result<File> {
    OpenOptions::new().append(true).create(true).open(path)
}

pub fn start(path: &str) -> Option<()> {
    PATH.set(path.into()).ok()?;
    let is_open = path.is_empty() || open(path).inspect_err(|error| eprintln!("{error}")).is_ok();
    is_open.then_some(())
}

pub fn write(line: &str) {
    let path = show();
    if path.is_empty() {
        eprintln!("{line}");
    } else {
        let line = format!("{line}\n");
        let _ = open(&path).and_then(|mut file| file.write_all(line.as_bytes()));
    }
}
