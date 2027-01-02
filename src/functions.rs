use std::collections::BTreeMap;
use std::io::Write;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};

use mlua::Table;

use crate::backlog;
use crate::cluster::map;
use crate::replicas::{self, Changes};
use crate::scan::matches;
use crate::scripts::{self, Found, Loaded, Script};
use crate::valkey_format::{SKIPS_SUMS, check_libraries, next_library};
use crate::watch::count_changes;
use crate::{
    ERROR_LIMIT, Key, OUT_OF_MEMORY, bulk, bulks, change_texts, missing, set_kind, shorten, values,
};

pub const NOT_FOUND: &str = "-ERR Function not found\r\n";
pub const NOT_READ_ONLY: &str =
    "-ERR Can not execute a script with write flag using *_ro command.\r\n";
const BAD_FIRST_LINE: &str = "Invalid library metadata";
const BAD_NAME: &str = "Library names can only contain letters, numbers, or underscores(_) \
    and must be at least one character long";
const BAD_POLICY: &str =
    "Wrong restore policy given, value should be either FLUSH, APPEND or REPLACE.";
const DAMAGED: &str = "DUMP payload version or checksum are wrong";
const NO_LIBRARIES: &str = "The libraries cannot be read";
const NO_NAME: &str = "library name argument was not given";
const NO_STATE: &str = "Lua cannot be started";
const CHANGES: [&[u8]; 4] = [b"DELETE", b"FLUSH", b"LOAD", b"RESTORE"];
const DUMP_START: &[u8] = b"functions\x01";
const FUNCTION_MEMORY: usize = 1500;

static LIBRARIES: Mutex<Libraries> = Mutex::new(Libraries::new());

#[derive(Clone)]
struct Libraries {
    all: BTreeMap<String, Arc<Library>>,
    owners: BTreeMap<String, String>,
}

struct Library {
    text: Key,
    functions: BTreeMap<String, Function>,
}

struct Function {
    name: String,
    description: Option<Key>,
    flags: Vec<String>,
    script: Found,
}

fn read_name(text: &[u8]) -> Loaded<String> {
    let has_start = text.starts_with(b"#!");
    has_start.then_some(()).ok_or("Missing library metadata")?;
    let end = text.iter().position(|byte| *byte == b'\n');
    let end = end.ok_or(BAD_FIRST_LINE)?;
    let words = scripts::read_first_line(&text[..end]);
    let (engine, words) = words.ok_or(BAD_FIRST_LINE)?;
    let mut name = None;
    for word in &words {
        let value = word.split_once('=');
        let value = value.filter(|(option, _)| option.eq_ignore_ascii_case("name"));
        let (_, value) = value.ok_or(format!("Invalid metadata value given: {word}"))?;
        let is_first = name.replace(value).is_none();
        is_first
            .then_some(())
            .ok_or("Invalid metadata value, name argument was given multiple times")?;
    }
    let name = name.ok_or("Library name was not given")?;
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    let is_good = !name.is_empty() && name.bytes().all(is_plain);
    is_good.then_some(()).ok_or(BAD_NAME)?;
    let is_lua = engine.eq_ignore_ascii_case("lua");
    is_lua
        .then_some(())
        .ok_or(format!("Engine '{engine}' not found"))?;
    Ok(name.into())
}

fn read_function(table: &Table, hash: &str, text: &[u8]) -> Loaded<(String, Function)> {
    let name = table.raw_get::<String>("name")?;
    let flags = table.raw_get::<Vec<String>>("flags")?;
    let description = table.raw_get::<Option<mlua::LuaString>>("description")?;
    let script = Script::new(
        format!("{hash}:{name}"),
        text,
        Some(name.as_bytes()),
        true,
        |wanted| flags.iter().any(|flag| flag == wanted),
    );
    let function = Function {
        description: description.map(|text| (*text.as_bytes()).into()),
        flags,
        script: Arc::new(script),
        name: name.clone(),
    };
    Ok((name.to_lowercase(), function))
}

fn read_library(text: &[u8]) -> Loaded<(String, Arc<Library>)> {
    let (name, hash) = (read_name(text)?, scripts::sha1(text));
    let functions = scripts::use_state(|state| {
        let tables = state.load_library(text)?;
        let functions = tables.iter().map(|table| read_function(table, &hash, text));
        functions.collect::<Loaded<BTreeMap<_, _>>>()
    });
    let functions = functions.ok_or(NO_STATE)??;
    (!functions.is_empty())
        .then_some(())
        .ok_or("No functions registered")?;
    let text = text.into();
    Ok((name, Arc::new(Library { text, functions })))
}

impl Library {
    fn memory(&self) -> usize {
        let count = self.functions.len();
        self.text.len() * (count + 1) + FUNCTION_MEMORY * count
    }
}

impl Libraries {
    const fn new() -> Self {
        Libraries {
            all: BTreeMap::new(),
            owners: BTreeMap::new(),
        }
    }

    fn memory(&self) -> usize {
        self.all.values().map(|library| library.memory()).sum()
    }

    fn count(&self) -> [usize; 2] {
        let libraries = self.all.values();
        let functions = libraries.map(|library| library.functions.len());
        [self.all.len(), functions.sum()]
    }

    fn are_all_in(&self, others: &Libraries) -> bool {
        self.all.iter().all(|(name, library)| {
            let other = others.all.get(name);
            other.is_some_and(|other| Arc::ptr_eq(library, other))
        })
    }

    fn for_valkey(&self) -> Changes {
        let mut changes = Changes::default();
        changes.add(&[b"FUNCTION", b"FLUSH"]);
        for library in self.all.values() {
            changes.add(&[b"FUNCTION", b"LOAD", &library.text]);
        }
        changes
    }

    fn check_name(&self, name: &str, replaces: bool, quote: &str) -> Loaded<()> {
        (replaces || !self.all.contains_key(name))
            .then_some(())
            .ok_or(format!("Library {quote}{name}{quote} already exists"))?;
        Ok(())
    }

    fn check(&self, name: &str, library: &Library, replaces: bool, quote: &str) -> Loaded<()> {
        self.check_name(name, replaces, quote)?;
        for (key, function) in &library.functions {
            let is_free = self.owners.get(key).is_none_or(|owner| owner == name);
            is_free
                .then_some(())
                .ok_or(format!("Function {} already exists", function.name))?;
        }
        Ok(())
    }

    fn add(
        &mut self,
        (name, library): (String, Arc<Library>),
        replaces: bool,
        quote: &str,
    ) -> Loaded<()> {
        self.check(&name, &library, replaces, quote)?;
        self.remove(&name);
        let keys = library.functions.keys().cloned();
        self.owners.extend(keys.map(|key| (key, name.clone())));
        self.all.insert(name, library);
        Ok(())
    }

    fn read(&mut self, text: &[u8]) -> Loaded<()> {
        self.check_name(&read_name(text)?, false, "'")?;
        self.add(read_library(text)?, false, "'")
    }

    fn join(&mut self, others: Libraries, replaces: bool) -> Loaded<()> {
        for name in others.all.keys() {
            self.check_name(name, replaces, "")?;
            self.remove(name);
        }
        let mut others = others.all.into_iter();
        others.try_for_each(|library| self.add(library, replaces, ""))
    }

    fn remove(&mut self, name: &str) -> Option<()> {
        let library = self.all.remove(name)?;
        for key in library.functions.keys() {
            self.owners.remove(key);
        }
        Some(())
    }

    fn find(&self, name: &str) -> Option<&Function> {
        let library = self.all.get(self.owners.get(name)?)?;
        library.functions.get(name)
    }
}

fn change(is_limited: bool, update: impl FnOnce(&mut Libraries) -> Loaded<()>) -> Loaded<()> {
    let mut libraries = LIBRARIES.lock().ok().ok_or(NO_LIBRARIES)?;
    let mut next = libraries.clone();
    update(&mut next)?;
    change_texts(libraries.memory(), next.memory(), is_limited)?;
    let removes = !libraries.are_all_in(&next);
    *libraries = next;
    count_changes(0, 1);
    if replicas::are_there() {
        let mut changes = Changes::default();
        let words = [
            &b"FUNCTION"[..],
            b"RESTORE",
            &to_bytes(&libraries),
            b"FLUSH",
        ];
        if backlog::is_on() {
            changes.add_both(libraries.for_valkey(), |changes| changes.add(&words));
        } else {
            changes.add(&words);
        }
        changes.send();
    }
    let is_empty = libraries.all.is_empty();
    drop(libraries);
    if removes {
        scripts::give_memory_back(is_empty);
    }
    Ok(())
}

pub fn count_known() -> Option<[usize; 3]> {
    let known = LIBRARIES.lock().ok()?;
    let [libraries, functions] = known.count();
    Some([libraries, functions, known.memory()])
}

pub fn dump() -> Option<Vec<u8>> {
    Some(to_bytes(&*LIBRARIES.lock().ok()?))
}

pub fn texts() -> Option<Vec<Key>> {
    let libraries = LIBRARIES.lock().ok()?;
    let texts = libraries.all.values().map(|library| library.text.clone());
    Some(texts.collect())
}

fn to_bytes(libraries: &Libraries) -> Vec<u8> {
    pack(libraries.all.values().map(|library| &library.text))
}

pub fn pack<'a>(texts: impl Iterator<Item = &'a Key>) -> Vec<u8> {
    let mut bytes = DUMP_START.to_vec();
    for text in texts {
        values::write_bytes(text, &mut bytes);
    }
    let sum = values::add_up(&bytes);
    bytes.extend(sum.to_le_bytes());
    bytes
}

pub fn check(text: &[u8]) -> Result<(), String> {
    let read = read_library(text);
    read.map(|_| ()).map_err(|error| error.to_string())
}

fn from_bytes(bytes: &[u8]) -> Option<Vec<Key>> {
    let (content, sum) = bytes.split_last_chunk()?;
    let is_whole = values::add_up(content) == u64::from_le_bytes(*sum);
    let mut rest = (is_whole || SKIPS_SUMS.load(Relaxed))
        .then_some(content)?
        .strip_prefix(DUMP_START)?;
    let mut texts = Vec::new();
    while !rest.is_empty() {
        texts.push(values::read_bytes(&mut rest)?);
    }
    Some(texts)
}

fn read_libraries(bytes: &[u8]) -> Loaded<Libraries> {
    let mut libraries = Libraries::new();
    if let Some(texts) = from_bytes(bytes) {
        texts.iter().try_for_each(|text| libraries.read(text))?;
        return Ok(libraries);
    }
    let mut rest = check_libraries(bytes).ok_or(DAMAGED)?;
    while let Some(text) = next_library(&mut rest) {
        libraries.read(&text?)?;
    }
    Ok(libraries)
}

fn refuse(parts: &[&[u8]], replies: &mut Vec<u8>) {
    let shown = shorten(&parts.concat(), ERROR_LIMIT * 8);
    replies.extend([b"-ERR ", &*shown, b"\r\n"].concat());
}

fn load(options: &[Key], text: &[u8], replies: &mut Vec<u8>) -> Loaded<()> {
    for option in options {
        if !option.eq_ignore_ascii_case(b"REPLACE") {
            refuse(&[b"Unknown option given: ", option], replies);
            return Ok(());
        }
    }
    let (name, replaces) = (read_name(text)?, !options.is_empty());
    let libraries = LIBRARIES.lock().ok().ok_or(NO_LIBRARIES)?;
    libraries.check_name(&name, replaces, "'")?;
    drop(libraries);
    let library = read_library(text)?;
    change(true, |libraries| libraries.add(library, replaces, "'"))?;
    bulk(name.as_bytes(), replies);
    Ok(())
}

pub fn restore(bytes: &[u8], policy: Option<&Key>, is_limited: bool) -> Loaded<()> {
    let policy = policy.map_or(b"APPEND".to_vec(), |policy| policy.to_ascii_uppercase());
    let is_known = [&b"APPEND"[..], b"REPLACE", b"FLUSH"].contains(&&*policy);
    is_known.then_some(()).ok_or(BAD_POLICY)?;
    let read = read_libraries(bytes)?;
    change(is_limited, |libraries| {
        if policy == b"FLUSH" {
            *libraries = Libraries::new();
        }
        libraries.join(read, policy == b"REPLACE")
    })
}

fn describe(function: &Function, protocol: i64, replies: &mut Vec<u8>) -> std::io::Result<()> {
    write!(replies, "{}$4\r\nname\r\n", map(protocol, 3))?;
    bulk(function.name.as_bytes(), replies);
    replies.extend(b"$11\r\ndescription\r\n");
    let mut description = Vec::new();
    missing(protocol, &mut description);
    if let Some(text) = &function.description {
        description.clear();
        bulk(text, &mut description);
    }
    replies.extend(description);
    let (kind, count) = (set_kind(protocol), function.flags.len());
    write!(replies, "$5\r\nflags\r\n{kind}{count}\r\n")?;
    for flag in &function.flags {
        write!(replies, "+{flag}\r\n")?;
    }
    Ok(())
}

fn list(mut options: &[Key], protocol: i64, replies: &mut Vec<u8>) -> Loaded<()> {
    let (mut pattern, mut with_code) = (None, false);
    while let [option, rest @ ..] = options {
        options = match (&*option.to_ascii_uppercase(), rest) {
            (b"WITHCODE", _) if !with_code => {
                with_code = true;
                rest
            }
            (b"LIBRARYNAME", _) if pattern.is_none() => {
                let (name, rest) = rest.split_first().ok_or(NO_NAME)?;
                pattern = Some(name.to_ascii_lowercase());
                rest
            }
            _ => {
                refuse(&[b"Unknown argument ", option], replies);
                return Ok(());
            }
        };
    }
    let libraries = LIBRARIES.lock().ok().ok_or(NO_LIBRARIES)?;
    let pattern = pattern.unwrap_or(b"*".into());
    let found = libraries
        .all
        .iter()
        .filter(|(name, _)| matches(&pattern, name.to_lowercase().as_bytes()));
    let found = found.collect::<Vec<_>>();
    write!(replies, "*{}\r\n", found.len())?;
    for (name, library) in found {
        let fields = map(protocol, 3 + usize::from(with_code));
        write!(replies, "{fields}$12\r\nlibrary_name\r\n")?;
        bulk(name.as_bytes(), replies);
        let count = library.functions.len();
        write!(
            replies,
            "$6\r\nengine\r\n$3\r\nLUA\r\n$9\r\nfunctions\r\n*{count}\r\n"
        )?;
        for function in library.functions.values() {
            describe(function, protocol, replies)?;
        }
        if with_code {
            replies.extend(b"$12\r\nlibrary_code\r\n");
            bulk(&library.text, replies);
        }
    }
    Ok(())
}

fn describe_run(protocol: i64, replies: &mut Vec<u8>) -> Loaded<()> {
    write!(replies, "{}$14\r\nrunning_script\r\n", map(protocol, 2))?;
    match scripts::find_long_function() {
        Some((name, command, time)) => {
            write!(replies, "{}$4\r\nname\r\n", map(protocol, 3))?;
            bulk(name.as_bytes(), replies);
            replies.extend(b"$7\r\ncommand\r\n");
            bulks('*', command.len(), command.iter(), replies);
            write!(replies, "$11\r\nduration_ms\r\n:{}\r\n", time.as_millis())?;
        }
        None => missing(protocol, replies),
    }
    let libraries = LIBRARIES.lock().ok().ok_or(NO_LIBRARIES)?;
    let [count, functions] = libraries.count();
    let (one, two) = (map(protocol, 1), map(protocol, 2));
    write!(
        replies,
        "$7\r\nengines\r\n{one}$3\r\nLUA\r\n{two}$15\r\nlibraries_count\r\n:{count}\r\n\
        $15\r\nfunctions_count\r\n:{functions}\r\n"
    )?;
    Ok(())
}

fn answer(name: &[u8], request: &[Key], protocol: i64, replies: &mut Vec<u8>) -> Loaded<()> {
    match (name, &request[2..]) {
        (b"FLUSH", [_, _, ..]) | (b"RESTORE", [_, _, _, ..]) => {
            let shown = String::from_utf8_lossy(&request[1]);
            return Err(format!(
                "unknown subcommand or wrong number of arguments for '{shown}'. Try FUNCTION HELP."
            )
            .into());
        }
        (b"LOAD", [options @ .., text]) => return load(options, text, replies),
        (b"LIST", options) => return list(options, protocol, replies),
        (b"STATS", _) => return describe_run(protocol, replies),
        (b"DUMP", _) => {
            let bytes = dump().ok_or(NO_LIBRARIES)?;
            bulk(&bytes, replies);
            return Ok(());
        }
        (b"RESTORE", [bytes, policy @ ..]) => restore(bytes, policy.first(), true)?,
        (b"DELETE", [name]) => change(false, |libraries| {
            let name = String::from_utf8_lossy(name);
            Ok(libraries.remove(&name).ok_or("Library not found")?)
        })?,
        (b"FLUSH", modes) => {
            let is_mode = |mode: &Key| {
                mode.eq_ignore_ascii_case(b"SYNC") || mode.eq_ignore_ascii_case(b"ASYNC")
            };
            let are_modes = modes.iter().all(is_mode);
            are_modes
                .then_some(())
                .ok_or("FUNCTION FLUSH only supports SYNC|ASYNC option")?;
            change(false, |libraries| {
                *libraries = Libraries::new();
                Ok(())
            })?;
        }
        _ => {
            replies.extend(scripts::kill(true).ok_or(NO_LIBRARIES)?.as_bytes());
            return Ok(());
        }
    }
    replies.extend(b"+OK\r\n");
    Ok(())
}

pub fn manage(name: &[u8], request: &[Key], protocol: i64, replies: &mut Vec<u8>) {
    if let Err(error) = answer(name, request, protocol, replies) {
        let error = error.to_string();
        if error == OUT_OF_MEMORY {
            replies.extend(error.as_bytes());
        } else {
            refuse(&[error.as_bytes()], replies);
        }
    }
}

pub fn find(name: &[u8], only_reads: bool) -> Option<Result<Found, Vec<u8>>> {
    let libraries = LIBRARIES.lock().ok()?;
    let found = str::from_utf8(name)
        .ok()
        .and_then(|name| libraries.find(name));
    let found = found.or_else(|| libraries.find(&String::from_utf8_lossy(name).to_lowercase()));
    let found = found.ok_or(NOT_FOUND).and_then(|function| {
        let is_allowed = !only_reads || function.script.reads_only;
        is_allowed.then_some(&function.script).ok_or(NOT_READ_ONLY)
    });
    Some(found.cloned().map_err(Into::into))
}

pub fn is_change(name: &[u8], request: &[Key]) -> bool {
    let is_one = |word: &Key| {
        let mut changes = CHANGES.iter();
        changes.any(|change| word.eq_ignore_ascii_case(change))
    };
    (name == b"FUNCTION") & request.get(1).is_some_and(is_one)
}
