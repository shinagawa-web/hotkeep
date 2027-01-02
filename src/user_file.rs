use std::collections::BTreeSet;
use std::fmt::Write;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::Path;
use std::sync::{Arc, OnceLock};

use crate::users::{self, Known, UNKNOWN, User};
use crate::{Key, now};

const NO_FILE: &str = "-ERR This instance is not configured to use an ACL file. You may want to \
    specify users via the ACL SETUSER command and then issue a CONFIG REWRITE (assuming you have \
    a configuration file set) in order to store users in the configuration.\r\n";
const NOT_SAVED: &str = "-ERR There was an error trying to save the ACLs. Please check the \
    server logs for more information\r\n";
const UNCHANGED: &str = "WARNING: ACL errors detected, no change to the previously active ACL \
    rules was performed";

/// The file that was named at the start.
pub static PATH: OnceLock<String> = OnceLock::new();

/// The name of the file, if there is one.
pub fn find_path() -> Option<&'static String> {
    PATH.get().filter(|path| !path.is_empty())
}

/// The errors of the lines, all in one text.
struct Reader<'a> {
    path: &'a str,
    errors: String,
}

impl Reader<'_> {
    fn note(&mut self, line: usize, error: &str) {
        let _ = write!(self.errors, "{}:{line}{error}", self.path);
    }

    fn read_role(&mut self, known: &mut Known, line: usize, words: &[Key]) {
        let Some((name, rules)) = words.split_first() else {
            return self.note(line, ": role line requires a role name. ");
        };
        let shown = String::from_utf8_lossy(name);
        if let Err(reason) = users::check_role_name(name) {
            let error = format!(": invalid role name '{shown}': {reason}. ");
            return self.note(line, &error);
        }
        if known.roles.contains_key(name) {
            self.errors += &format!("WARNING: Duplicate role '{shown}' found on line {line}. ");
            return;
        }
        match users::make_role(name, None, rules, &known.roles) {
            Ok(role) => {
                known.roles.insert(name.clone(), Arc::new(role));
            }
            Err(error) => {
                let error = String::from_utf8_lossy(&error);
                self.note(line, &format!(": {error}. "));
            }
        }
    }

    fn read_user(&mut self, known: &mut Known, line: usize, words: &[Key]) {
        let Some((name, rules)) = words.split_first() else {
            let error = " should start with user keyword followed by the username. ";
            return self.note(line, error);
        };
        let shown = String::from_utf8_lossy(name);
        if !users::is_free(name) {
            self.errors.push('\'');
            let error = format!(": username '{shown}' contains invalid characters. ");
            return self.note(line, &error);
        }
        if known.users.contains_key(name) {
            self.errors += &format!("WARNING: Duplicate user '{shown}' found on line {line}. ");
            return;
        }
        let mut user = User::new(name);
        let Ok(rules) = users::join_selectors(rules) else {
            return self.note(line, ": Unmatched parenthesis in selector definition.");
        };
        let mut is_first = true;
        for rule in rules {
            let error = match user.change(&rule, &known.roles) {
                Err(UNKNOWN) => {
                    let rule = String::from_utf8_lossy(&rule);
                    format!(": Error in applying operation '{rule}': {UNKNOWN}. ")
                }
                Err(error) if is_first => {
                    is_first = false;
                    format!(": {error}. ")
                }
                _ => continue,
            };
            self.note(line, &error);
        }
        known.users.insert(name.clone(), Arc::new(user));
    }
}

fn read(path: &str, text: &[u8]) -> Result<Known, String> {
    let mut reader = Reader {
        path,
        errors: String::new(),
    };
    let lines = text.split(|byte| *byte == b'\n').map(<[u8]>::trim_ascii);
    let lines = lines.enumerate().filter(|(_, line)| !line.is_empty());
    let lines = lines.map(|(place, line)| {
        let words = line.split(|byte| *byte == b' ').map(Key::from);
        (place + 1, words.collect::<Vec<_>>())
    });
    let lines: Vec<_> = lines.collect();
    let mut known = Known::default();
    for (line, words) in lines.iter().filter(|(_, words)| *words[0] == *b"role") {
        reader.read_role(&mut known, *line, &words[1..]);
    }
    for (line, words) in lines.iter().filter(|(_, words)| *words[0] != *b"role") {
        if *words[0] == *b"user" {
            reader.read_user(&mut known, *line, &words[1..]);
        } else {
            reader.note(*line, " should start with user or role keyword. ");
        }
    }
    let errors = reader.errors;
    errors.is_empty().then_some(known).ok_or(errors + UNCHANGED)
}

/// Takes the users of the file in place of all others. Returns the names of those that are gone.
pub fn load(path: &str) -> Result<BTreeSet<Key>, String> {
    let text = fs::read(path).map_err(|error| {
        let error = error.to_string();
        let reason = error.split(" (os error").next().unwrap_or_default();
        format!("Error loading ACLs, opening file '{path}': {reason}")
    })?;
    Ok(users::replace(read(path, &text)?))
}

fn write(path: &str) -> io::Result<()> {
    let new = format!("{path}.tmp-{}-{}", std::process::id(), now());
    let mut lines = users::describe_all();
    lines.iter_mut().for_each(|line| line.push(b'\n'));
    let written = File::create(&new).and_then(|mut file| {
        file.write_all(&lines.concat())?;
        file.sync_all()?;
        fs::rename(&new, path)
    });
    if written.is_err() {
        let _ = fs::remove_file(&new);
    }
    written?;
    let folder = Path::new(path)
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty());
    File::open(folder.unwrap_or(Path::new(".")))?.sync_all()
}

pub fn save() -> Result<(), Vec<u8>> {
    let path = find_path().ok_or(NO_FILE)?;
    write(path).map_err(|error| {
        eprintln!("cannot save the users in {path}: {error}");
        NOT_SAVED.into()
    })
}

pub fn load_again() -> Result<BTreeSet<Key>, Vec<u8>> {
    let path = find_path().ok_or(NO_FILE)?;
    load(path).map_err(|errors| format!("-ERR {errors}\r\n").into())
}
