use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

pub const SETTING: &str = "logfile";
pub const LEVEL: &str = "loglevel";
pub const LEVELS: &[&str] = &["debug", "verbose", "notice", "warning", "nothing"];
pub const NOTICE: usize = 2;
pub const WARNING: usize = 3;
const NO_LEVEL: &str =
    "argument(s) must be one of the following: debug, verbose, notice, warning, nothing";

pub static PATH: OnceLock<String> = OnceLock::new();
static LEAST: AtomicUsize = AtomicUsize::new(NOTICE);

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

pub fn read_level(text: &[u8]) -> Result<usize, &'static str> {
    let mut levels = LEVELS.iter();
    let found = levels.position(|level| text.eq_ignore_ascii_case(level.as_bytes()));
    found.ok_or(NO_LEVEL)
}

pub fn choose(level: usize) {
    LEAST.store(level, Relaxed);
}

pub fn show_level() -> String {
    LEVELS[LEAST.load(Relaxed)].into()
}

pub fn takes(level: usize) -> bool {
    level >= LEAST.load(Relaxed)
}

pub fn write(level: usize, line: &str) {
    if !takes(level) {
        return;
    }
    let path = show();
    if path.is_empty() {
        eprintln!("{line}");
    } else {
        let line = format!("{line}\n");
        let _ = open(&path).and_then(|mut file| file.write_all(line.as_bytes()));
    }
}
