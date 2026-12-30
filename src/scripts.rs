use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::error::Error;
use std::ffi::CStr;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use mlua::chunk::ChunkMode;
use mlua::debug::Debug;
use mlua::thread::ThreadStatus;
use mlua::{
    Function, HookTriggers, IntoLua, Lua, LuaOptions, StdLib, Table, Thread, Value, VmState, ffi,
    lua_State,
};
use tokio::task::block_in_place;

use crate::calls::{self, Tally};
use crate::clients::Client;
use crate::commands::{self, Shards};
use crate::lua_patterns::{Part, Search};
use crate::measures::{self, SETTINGS};
use crate::script_libraries::{read_raw_text, run_raw};
use crate::slots::find_slot;
use crate::{
    ENTRY_MEMORY, KEEPS_DATA, Key, Locks, MEMORY_LIMIT, NOT_A_NUMBER, OUT_OF_MEMORY, Outcome,
    REDIS_VERSION, SHARDS, STORED, bulk, cluster, find_shard, functions, hash_key, is_full, keys,
    missing, parse_number, replicas, script_libraries, select, shorten, split_words,
};

const BUSY: &str =
    "-BUSY Valkey is busy running a script. You can only call SCRIPT KILL or SHUTDOWN NOSAVE.\r\n";
const BUSY_FUNCTION: &str = "-BUSY Valkey is busy running a script. You can only call FUNCTION KILL or SHUTDOWN NOSAVE.\r\n";
const NO_SCRIPT: &str = "-NOSCRIPT No matching script.\r\n";
const NOT_BUSY: &str = "-NOTBUSY No scripts in execution right now.\r\n";
const UNKILLABLE: &str = "-UNKILLABLE Sorry the script already executed write commands against \
    the dataset. You can either wait the script termination or kill the server in a hard way using \
    the SHUTDOWN NOSAVE command.\r\n";
const KILLED_REPLY: &str = "-ERR Script killed by user with SCRIPT KILL.";
const KILLED_FUNCTION: &str = "-ERR Script killed by user with FUNCTION KILL.";
const BAD_WORDS: &str = "ERR Command arguments must be strings or integers";
const BAD_COUNT: &str = "-ERR Bad number of keys provided\r\n";
const LOCK_MISSED: &str = "ERR Script used a key it did not declare while that key was busy";
const NO_CLUSTER: &str = "-ERR Can not run script on cluster, 'no-cluster' flag is set.\r\n";
const NOT_ALLOWED: &str = "ERR This Valkey command is not allowed from script";
const NOT_LOCAL: &str = "ERR Attempted to access a non local key in a cluster node";
const ONLY_READS: &str = "ERR Write commands are not allowed from read-only scripts.";
const OTHER_SLOT: &str = "ERR Script attempted to access keys that do not hash to the same slot";
const TOO_DEEP: &str = "-ERR reached lua stack limit\r\n";
const MEMORY: usize = 256 * 1024 * 1024;
const DEPTH: usize = 100;
const TABLES: usize = 1_000_000;
const KEPT: usize = 1000;
const HANDOVER: Duration = Duration::from_millis(1);
const HANDOVER_PAUSE: Duration = Duration::from_millis(100);
const INSTRUCTIONS: u32 = 10000;
const LOAD_LIMIT: Duration = Duration::from_millis(500);
const LOADS_TOO_LONG: &str = "Error registering functions: ERR FUNCTION LOAD timeout";
const OWN_CHUNK: &str = "=scripts.lua";
const COROUTINES: &str = "coroutines";

const FLAGS: [&str; 5] = [
    "allow-cross-slot-keys",
    "allow-oom",
    "allow-stale",
    "no-cluster",
    "no-writes",
];

const NEVER_REFUSED: &[&[u8]] = &[
    b"AUTH",
    b"DISCARD",
    b"HELLO",
    b"MULTI",
    b"PSUBSCRIBE",
    b"PUNSUBSCRIBE",
    b"QUIT",
    b"RESET",
    b"SELECT",
    b"SHUTDOWN",
    b"SSUBSCRIBE",
    b"SUBSCRIBE",
    b"SUNSUBSCRIBE",
    b"UNSUBSCRIBE",
    b"UNWATCH",
    b"WATCH",
];
const REFUSED_COMMANDS: &[&[u8]] = &[
    b"ACL",
    b"ASKING",
    b"AUTH",
    b"BGSAVE",
    b"CLIENT",
    b"CONFIG",
    b"DEBUG",
    b"DISCARD",
    b"EVAL",
    b"EVALSHA",
    b"EVALSHA_RO",
    b"EVAL_RO",
    b"EXEC",
    b"FAILOVER",
    b"FCALL",
    b"FCALL_RO",
    b"FUNCTION",
    b"HELLO",
    b"LATENCY",
    b"MIGRATE",
    b"MODULE",
    b"MONITOR",
    b"MULTI",
    b"PSUBSCRIBE",
    b"PUNSUBSCRIBE",
    b"QUIT",
    b"READONLY",
    b"READWRITE",
    b"REPLICAOF",
    b"RESET",
    b"ROLE",
    b"SAVE",
    b"SCRIPT",
    b"SHUTDOWN",
    b"SLAVEOF",
    b"SSUBSCRIBE",
    b"SUBSCRIBE",
    b"SUNSUBSCRIBE",
    b"UNSUBSCRIBE",
    b"UNWATCH",
    b"WATCH",
];
const SPREADING_COMMANDS: &[&[u8]] = &[b"PFCOUNT", b"PUBLISH", b"SPUBLISH"];
const SHRINKING_COMMANDS: &[&[u8]] = &[
    b"BLPOP",
    b"BRPOP",
    b"BZPOPMAX",
    b"BZPOPMIN",
    b"DEL",
    b"DELEX",
    b"DELIFEQ",
    b"EXPIRE",
    b"EXPIREAT",
    b"FLUSHALL",
    b"FLUSHDB",
    b"GETDEL",
    b"HDEL",
    b"HGETDEL",
    b"LMPOP",
    b"LPOP",
    b"LREM",
    b"LTRIM",
    b"PERSIST",
    b"PEXPIRE",
    b"PEXPIREAT",
    b"RPOP",
    b"SPOP",
    b"SREM",
    b"UNLINK",
    b"XDEL",
    b"XTRIM",
    b"ZMPOP",
    b"ZPOPMAX",
    b"ZPOPMIN",
    b"ZREM",
    b"ZREMRANGEBYLEX",
    b"ZREMRANGEBYRANK",
    b"ZREMRANGEBYSCORE",
];

const UNKNOWN: u8 = 0;
const KEEPS: u8 = 1;
const STRAYS: u8 = 2;

const RUNS: u8 = 0;
const WROTE: u8 = 1;
const KILLED: u8 = 2;

pub static WERE_RUN: AtomicBool = AtomicBool::new(false);
static LONG: AtomicUsize = AtomicUsize::new(0);
static LONG_FUNCTION: AtomicBool = AtomicBool::new(false);
static LONG_RUNS: Mutex<Vec<Long>> = Mutex::new(Vec::new());
static SCRIPTS: LazyLock<Mutex<BTreeMap<String, Arc<Script>>>> = LazyLock::new(Mutex::default);

thread_local! {
    pub static REFUSED: Cell<bool> = const { Cell::new(false) };
    static TIME: Cell<Option<Duration>> = const { Cell::new(None) };
    static PLACE: RefCell<Option<String>> = const { RefCell::new(None) };
    static WATCH: RefCell<Option<Watch>> = const { RefCell::new(None) };
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub struct Script {
    text: Key,
    pub reads_only: bool,
    in_one_slot: bool,
    not_in_cluster: bool,
    ignores_limit: bool,
    adds_data: bool,
    habit: AtomicU8,
}

type Call = (String, Vec<Key>);

struct Long {
    start: Instant,
    stage: Arc<AtomicU8>,
    function: Option<Call>,
}

struct Watch {
    start: Instant,
    function: Option<Call>,
    handovers: u32,
    end: Duration,
    stage: Arc<AtomicU8>,
}

pub struct State {
    lua: Lua,
    start: Function,
    load: Function,
    compiled: HashMap<String, Function>,
    protocol: Arc<AtomicU8>,
}

struct Run<'a> {
    client: &'a mut Client,
    held: &'a mut Locks,
    declared: BTreeSet<usize>,
    reads_only: bool,
    is_full: bool,
    in_one_slot: bool,
    slot: Option<usize>,
    strays: bool,
    stage: Arc<AtomicU8>,
    protocol: Arc<AtomicU8>,
    tally: Tally,
}

pub type Found = (String, Arc<Script>);
pub type Loaded<T> = Result<T, Box<dyn Error>>;

struct LongRun(Arc<AtomicU8>);

impl Script {
    pub fn new(text: &[u8], has_flags: bool, has: impl Fn(&str) -> bool) -> Script {
        Script {
            text: text.into(),
            reads_only: has("no-writes"),
            in_one_slot: has_flags && !has("allow-cross-slot-keys"),
            not_in_cluster: has("no-cluster"),
            ignores_limit: has("allow-oom"),
            adds_data: has_flags && !has("allow-oom") && !has("no-writes"),
            habit: AtomicU8::new(UNKNOWN),
        }
    }
}

impl Drop for LongRun {
    fn drop(&mut self) {
        TIME.set(None);
        if let Ok(mut runs) = LONG_RUNS.lock() {
            runs.retain(|run| !Arc::ptr_eq(&run.stage, &self.0));
            note_long(&runs);
        }
    }
}

fn note_long(runs: &[Long]) {
    LONG.store(runs.len(), Relaxed);
    LONG_FUNCTION.store(runs.iter().any(|run| run.function.is_some()), Relaxed);
}

pub fn busy_reply() -> &'static str {
    [BUSY, BUSY_FUNCTION][usize::from(LONG_FUNCTION.load(Relaxed))]
}

pub fn find_long_function() -> Option<(String, Vec<Key>, Duration)> {
    let runs = LONG_RUNS.lock().ok()?;
    runs.iter().find_map(|run| {
        let (name, command) = run.function.clone()?;
        Some((name, command, run.start.elapsed()))
    })
}

pub fn is_busy() -> bool {
    LONG.load(Relaxed) > 0
}

pub fn is_refused(name: &[u8], request: &[Key]) -> bool {
    if !is_busy() {
        return false;
    }
    let has = |wanted: &[u8]| {
        let mut words = request[1..].iter();
        words.any(|word| word.eq_ignore_ascii_case(wanted))
    };
    let is_function = LONG_FUNCTION.load(Relaxed);
    let stopping = [b"SCRIPT", &b"FUNCTION"[..]][usize::from(is_function)];
    let is_allowed = name == stopping && has(b"KILL") || name == b"FUNCTION" && has(b"STATS");
    !is_allowed && !NEVER_REFUSED.contains(&name) && commands::is_valid(name, request)
}

pub fn frozen_time() -> Option<Duration> {
    TIME.get()
}

pub fn sha1(text: &[u8]) -> String {
    let mut state = [
        0x67452301u32,
        0xefcdab89,
        0x98badcfe,
        0x10325476,
        0xc3d2e1f0,
    ];
    let mut padded = text.to_vec();
    padded.push(0x80);
    padded.resize(padded.len().next_multiple_of(64), 0);
    if text.len() % 64 > 55 {
        padded.resize(padded.len() + 64, 0);
    }
    let end = padded.len() - 8;
    padded[end..].copy_from_slice(&(text.len() as u64 * 8).to_be_bytes());
    for block in padded.as_chunks::<64>().0 {
        let mut words = [0; 80];
        for (word, bytes) in words.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for place in 16..80 {
            let mixed = words[place - 3] ^ words[place - 8] ^ words[place - 14] ^ words[place - 16];
            words[place] = mixed.rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = state;
        for (place, word) in words.into_iter().enumerate() {
            let (mixed, constant) = match place / 20 {
                0 => (b & c | !b & d, 0x5a827999),
                1 => (b ^ c ^ d, 0x6ed9eba1),
                2 => (b & c | b & d | c & d, 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6u32),
            };
            let next = a.rotate_left(5).wrapping_add(mixed).wrapping_add(e);
            (e, d, c, b) = (d, c, b.rotate_left(30), a);
            a = next.wrapping_add(constant).wrapping_add(word);
        }
        for (part, added) in state.iter_mut().zip([a, b, c, d, e]) {
            *part = part.wrapping_add(added);
        }
    }
    state.map(|part| format!("{part:08x}")).concat()
}

unsafe extern "C-unwind" fn run_native(state: *mut lua_State) -> i32 {
    unsafe {
        ffi::lua_pushvalue(state, ffi::lua_upvalueindex(1));
        ffi::lua_insert(state, 1);
        ffi::lua_call(state, ffi::lua_gettop(state) - 1, ffi::LUA_MULTRET);
        ffi::lua_gettop(state)
    }
}

unsafe extern "C-unwind" fn make_native(state: *mut lua_State) -> i32 {
    unsafe { ffi::lua_pushcclosure(state, run_native, 1) };
    1
}

fn find_place(lua: &Lua) -> Option<String> {
    let read = |debug: &Debug| {
        let source = debug.source().source?;
        let line = debug.current_line()?;
        (source != OWN_CHUNK).then(|| format!("{source}:{line}"))
    };
    let mut places = (0..).map_while(|level| lua.inspect_stack(level, read));
    places.find_map(|place| place)
}

impl State {
    fn new() -> mlua::Result<State> {
        let libraries = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::OS;
        let lua = Lua::new_with(libraries, LuaOptions::new())?;
        lua.set_memory_limit(MEMORY)?;
        let protocol = Arc::new(AtomicU8::new(2));
        let shared = protocol.clone();
        let hash = lua.create_function(|_, text: mlua::LuaString| Ok(sha1(&text.as_bytes())))?;
        let set_protocol = lua.create_function(move |_, version: u8| {
            shared.store(version, Relaxed);
            Ok(())
        })?;
        lua.globals()
            .set("searchtext", lua.create_function(search_text)?)?;
        let coroutines = lua.create_table()?;
        let is_weak = wrap(&lua, "__mode", "k")?;
        coroutines.set_metatable(is_weak.as_table().cloned())?;
        lua.set_named_registry_value(COROUTINES, &coroutines)?;
        lua.globals().set("coroutinesmade", coroutines)?;
        let check = lua.create_function(|lua, ()| check_or_stop(lua).map(drop))?;
        lua.globals().set("checkrun", check)?;
        let is_known = lua.create_function(|_, words: Vec<mlua::LuaString>| {
            let words: Vec<_> = words.iter().map(|word| (*word.as_bytes()).into()).collect();
            Ok(commands::is_known(&words))
        })?;
        lua.globals().set("isknown", is_known)?;
        let native = unsafe { lua.create_c_function(make_native) }?;
        lua.globals().set("native", native)?;
        let place = lua.create_function(|lua, ()| Ok(find_place(lua)))?;
        lua.globals().set("findplace", place)?;
        lua.globals().set("ownversion", env!("CARGO_PKG_VERSION"))?;
        lua.globals().set("redisversion", REDIS_VERSION)?;
        lua.globals().set("sha1hex", hash)?;
        lua.globals().set("setresp", set_protocol)?;
        script_libraries::add(&lua)?;
        let (start, load) = lua
            .load(include_str!("scripts.lua"))
            .set_name(OWN_CHUNK)
            .eval()?;
        Ok(State {
            lua,
            start,
            load,
            compiled: HashMap::new(),
            protocol,
        })
    }

    fn compile(&mut self, hash: &str, text: &[u8]) -> Result<Function, Vec<u8>> {
        if let Some(script) = self.compiled.get(hash) {
            return Ok(script.clone());
        }
        if let Some((library, _)) = hash.split_once(':') {
            self.compile_library(library, text).or(Err(""))?;
            return Ok(self.compiled.get(hash).cloned().ok_or("")?);
        }
        let chunk = self
            .lua
            .load(skip_first_line(text))
            .set_name("@user_script");
        let script = chunk.set_mode(ChunkMode::Text).into_function();
        let script = script.map_err(|error| {
            let error = error.to_string();
            let shown = error.trim_start_matches("syntax error: ");
            let shown = shorten(shown.as_bytes(), usize::MAX);
            [
                b"-ERR Error compiling script (new function): ",
                &*shown,
                b"\r\n",
            ]
            .concat()
        })?;
        let is_full = self.compiled.len() == KEPT;
        self.compiled.retain(|_, _| !is_full);
        self.compiled.insert(hash.into(), script.clone());
        Ok(script)
    }

    fn compile_library(&mut self, hash: &str, text: &[u8]) -> Loaded<()> {
        let tables = self.load_library(text)?;
        let has_room = tables.len() + self.compiled.len() <= KEPT;
        self.compiled.retain(|_, _| has_room);
        for table in tables {
            let name = table.raw_get::<String>("name")?;
            let callback = table.raw_get("callback")?;
            self.compiled.insert(format!("{hash}:{name}"), callback);
        }
        Ok(())
    }

    pub fn load_library(&self, text: &[u8]) -> Loaded<Vec<Table>> {
        let chunk = self
            .lua
            .load(skip_first_line(text))
            .set_name("@user_function");
        let library = chunk.set_mode(ChunkMode::Text).into_function();
        let library = library.map_err(|error| {
            let error = error.to_string();
            let shown = error.trim_start_matches("syntax error: ");
            format!("Error compiling function: {shown}")
        })?;
        let stage = Arc::new(AtomicU8::new(RUNS));
        watch(&self.lua, stage.clone(), None, LOAD_LIMIT)?;
        let load = &self.load;
        let result = load.call::<(Option<Vec<Table>>, Option<mlua::LuaString>)>(library);
        let is_killed = stage.load(Relaxed) == KILLED;
        (!is_killed).then_some(()).ok_or(LOADS_TOO_LONG)?;
        let (tables, error) = result?;
        let error = error.map(|error| error.to_string_lossy());
        let error = error.unwrap_or_default();
        Ok(tables.ok_or(error)?)
    }
}

fn skip_first_line(text: &[u8]) -> &[u8] {
    if !text.starts_with(b"#!") {
        return text;
    }
    let end = text.iter().position(|byte| *byte == b'\n');
    &text[end.unwrap_or(text.len())..]
}

pub fn use_state<T>(action: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with_borrow_mut(|state| {
        if state.is_none() {
            *state = State::new().ok();
        }
        let result = action(state.as_mut()?);
        state.take_if(|state| state.lua.used_memory() > MEMORY / 2);
        Some(result)
    })
}

pub fn read_first_line(line: &[u8]) -> Option<(String, Vec<String>)> {
    let words = split_words(line)?;
    let mut words = words.iter().map(|word| String::from_utf8_lossy(word));
    let engine = words.next()?[2..].into();
    Some((engine, words.map(Into::into).collect()))
}

fn read_flags(text: &[u8]) -> Result<Vec<String>, String> {
    let end = text.iter().position(|byte| *byte == b'\n');
    let end = end.ok_or("Invalid script shebang")?;
    let words = read_first_line(&text[..end]);
    let (engine, words) = words.ok_or("Invalid engine in script shebang")?;
    let mut flags = Vec::new();
    for word in words {
        let given = word.strip_prefix("flags=");
        let given = given.ok_or(format!("Unknown lua shebang option: {word}"))?;
        for flag in given.split(',').filter(|_| !given.is_empty()) {
            let is_known = FLAGS.contains(&flag);
            is_known
                .then_some(())
                .ok_or(format!("Unexpected flag in script shebang: {flag}"))?;
            flags.push(flag.into());
        }
    }
    let is_lua = engine.eq_ignore_ascii_case("lua");
    is_lua
        .then_some(flags)
        .ok_or(format!("Could not find scripting engine '{engine}'"))
}

pub fn adds_data(name: &[u8], text: &[u8]) -> bool {
    let found = match name {
        b"EVAL" | b"EVAL_RO" => return read_script(text).is_ok_and(|script| script.adds_data),
        b"EVALSHA" | b"EVALSHA_RO" => find(text).flatten(),
        _ => functions::find(text, false).and_then(Result::ok),
    };
    found.is_some_and(|(_, script)| script.adds_data)
}

fn read_script(text: &[u8]) -> Result<Script, String> {
    let has_flags = text.starts_with(b"#!");
    let flags = has_flags.then(|| read_flags(text)).transpose()?;
    let flags = flags.unwrap_or_default();
    Ok(Script::new(text, has_flags, |wanted| {
        flags.iter().any(|flag| flag == wanted)
    }))
}

fn load(text: &[u8]) -> Option<Result<Found, Vec<u8>>> {
    let hash = sha1(text);
    if let Some(script) = SCRIPTS.lock().ok()?.get(&hash) {
        return Some(Ok((hash, script.clone())));
    }
    let script = match read_script(text) {
        Ok(script) => Arc::new(script),
        Err(error) => return Some(Err(format!("-ERR {error}\r\n").into())),
    };
    if let Err(error) = use_state(|state| state.compile(&hash, text).map(drop))? {
        return Some(Err(error));
    }
    let mut scripts = SCRIPTS.lock().ok()?;
    scripts.insert(hash.clone(), script.clone());
    Some(Ok((hash, script)))
}

fn find(hash: &[u8]) -> Option<Option<Found>> {
    let hash = String::from_utf8_lossy(hash).to_ascii_lowercase();
    let script = SCRIPTS.lock().ok()?.get(&hash).cloned();
    Some(script.map(|script| (hash, script)))
}

pub fn manage(subcommand: &[u8], words: &[Key], replies: &mut Vec<u8>) -> Option<()> {
    match (subcommand, words) {
        (b"LOAD", [text]) => match load(text)? {
            Ok((hash, _)) => bulk(hash.as_bytes(), replies)?,
            Err(error) => replies.extend(error),
        },
        (b"SHOW", [hash]) => match find(hash)? {
            Some((_, script)) => bulk(&script.text, replies)?,
            None => replies.extend(NO_SCRIPT.as_bytes()),
        },
        (b"EXISTS", hashes) => {
            write!(replies, "*{}\r\n", hashes.len()).ok()?;
            for hash in hashes {
                write!(replies, ":{}\r\n", i32::from(find(hash)?.is_some())).ok()?;
            }
        }
        (b"FLUSH", [mode])
            if !mode.eq_ignore_ascii_case(b"SYNC") && !mode.eq_ignore_ascii_case(b"ASYNC") =>
        {
            replies.extend(b"-ERR SCRIPT FLUSH only support SYNC|ASYNC option\r\n")
        }
        (b"FLUSH", _) => {
            SCRIPTS.lock().ok()?.clear();
            replies.extend(b"+OK\r\n");
        }
        _ => replies.extend(kill(false)?.as_bytes()),
    }
    Some(())
}

pub fn kill(is_function: bool) -> Option<&'static str> {
    let runs = LONG_RUNS.lock().ok()?;
    let runs = runs
        .iter()
        .filter(|run| run.function.is_some() == is_function);
    let stop = |run: &Long| {
        let before = run.stage.compare_exchange(RUNS, KILLED, Relaxed, Relaxed);
        before != Err(WROTE)
    };
    let stopped: Vec<_> = runs.map(stop).collect();
    Some(match stopped.contains(&false) {
        true => UNKILLABLE,
        false if stopped.is_empty() => NOT_BUSY,
        false => "+OK\r\n",
    })
}

fn read_count(count: &[u8], rest: usize, is_function: bool) -> Outcome<usize> {
    let error = [NOT_A_NUMBER, BAD_COUNT][usize::from(is_function)];
    let count = parse_number(count, i64::MIN..=i64::MAX).ok_or(error)?;
    let count = usize::try_from(count).or(Err("-ERR Number of keys can't be negative\r\n"))?;
    let error = "-ERR Number of keys can't be greater than number of args\r\n";
    (count <= rest).then_some(count).ok_or(error)
}

pub fn run(
    name: &[u8],
    request: &mut [Key],
    client: &mut Client,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let is_function = name.starts_with(b"FCALL");
    let [_, text, count, words @ ..] = &*request else {
        crate::wrong_number(name, replies);
        return Some(());
    };
    let count = match read_count(count, words.len(), is_function) {
        Ok(count) => count,
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    let found = if is_function {
        functions::find(text, name.ends_with(b"_RO"))?
    } else if name.starts_with(b"EVALSHA") {
        find(text)?.ok_or(NO_SCRIPT.into())
    } else {
        load(text)?
    };
    let (hash, script) = match found {
        Ok(found) => found,
        Err(error) => {
            replies.extend(error);
            return Some(());
        }
    };
    if script.not_in_cluster && cluster::is_on() {
        replies.extend(NO_CLUSTER.as_bytes());
        return Some(());
    }
    WERE_RUN.store(true, Relaxed);
    let is_full = is_full(request) && !script.ignores_limit;
    let reads_only = script.reads_only || name.ends_with(b"_RO");
    let first = held.database * SHARDS;
    let (names, values) = words.split_at(count);
    let declared = names.iter().map(|key| first + find_shard(hash_key(key)));
    let declared: BTreeSet<_> = declared.collect();
    let (database, in_multi, protocol) = (held.database, held.in_multi, client.protocol);
    let mut result = None;
    while result.is_none() {
        let habit = script.habit.load(Relaxed);
        if !in_multi && habit == KEEPS && !measures::is_monitored() {
            keys::lock_tables(declared.clone(), held)?;
        } else if !in_multi {
            keys::lock_everything(held)?;
        }
        (held.in_multi, held.in_script, held.missed) = (true, true, false);
        let stage = Arc::new(AtomicU8::new(RUNS));
        let mut run = Run {
            client,
            held,
            declared: declared.clone(),
            reads_only,
            is_full,
            in_one_slot: script.in_one_slot && cluster::is_on(),
            slot: names.first().map(|key| find_slot(key)),
            strays: false,
            stage: stage.clone(),
            protocol: Arc::default(),
            tally: Tally::default(),
        };
        let function =
            is_function.then(|| (String::from_utf8_lossy(text).into(), request.to_vec()));
        let reply =
            use_state(|state| start(state, &hash, &script, names, values, function, &mut run));
        let strays = run.strays;
        let tally = run.tally;
        let missed = held.missed;
        client.protocol = protocol;
        held.database = database;
        (held.in_multi, held.in_script, held.missed) = (in_multi, false, false);
        held.let_go();
        if habit != STRAYS {
            script
                .habit
                .store([KEEPS, STRAYS][usize::from(strays)], Relaxed);
        }
        if !missed | in_multi | (stage.load(Relaxed) == WROTE) {
            tally.end(client);
            result = Some(reply??);
        }
    }
    replies.extend(result?);
    Some(())
}

fn start(
    state: &mut State,
    hash: &str,
    script: &Script,
    names: &[Key],
    values: &[Key],
    function: Option<Call>,
    run: &mut Run,
) -> Option<Vec<u8>> {
    let script = state.compile(hash, &script.text).ok()?;
    state.protocol.store(2, Relaxed);
    run.protocol = state.protocol.clone();
    let stage = run.stage.clone();
    TIME.set(SystemTime::UNIX_EPOCH.elapsed().ok());
    let long = LongRun(stage.clone());
    let killed = [KILLED_REPLY, KILLED_FUNCTION][usize::from(function.is_some())];
    watch(&state.lua, stage.clone(), function, Duration::MAX).ok()?;
    let protocol = run.client.protocol;
    let result = state.lua.scope(|scope| {
        let call = scope.create_function_mut(|lua, (words, count): (Table, usize)| {
            let Some(request) = read_request(lua, words, count)? else {
                return wrap(lua, "err", BAD_WORDS);
            };
            match run.call_counted(request) {
                Ok(reply) => read_reply(lua, &reply),
                Err(error) => wrap(lua, "err", error),
            }
        })?;
        let keys = list(&state.lua, names)?;
        let values = list(&state.lua, values)?;
        let value = state.start.call::<Value>((script, keys, values, call))?;
        let mut reply = Vec::new();
        write_value(&value, protocol, DEPTH, &Cell::new(TABLES), &mut reply)?;
        Ok(reply)
    });
    drop(long);
    if stage.load(Relaxed) == KILLED {
        let place = PLACE.take().unwrap_or_default();
        return Some(format!("{killed} script: on {place}.\r\n").into());
    }
    Some(result.unwrap_or(TOO_DEEP.into()))
}

fn watch(
    lua: &Lua,
    stage: Arc<AtomicU8>,
    function: Option<Call>,
    end: Duration,
) -> mlua::Result<()> {
    WATCH.set(Some(Watch {
        start: Instant::now(),
        function,
        handovers: 0,
        end,
        stage,
    }));
    let every = HookTriggers::new().every_nth_instruction(INSTRUCTIONS);
    lua.set_global_hook(every, |lua, _| check_or_stop(lua))
}

fn check_or_stop(lua: &Lua) -> mlua::Result<VmState> {
    let Err(error) = check_run() else {
        return Ok(VmState::Continue);
    };
    if let Some(place) = find_place(lua) {
        PLACE.set(Some(place));
    }
    let every = HookTriggers::new().every_nth_instruction(1);
    let stop = |_: &Lua, _: &Debug| Err(mlua::Error::runtime(KILLED_REPLY));
    lua.set_global_hook(every, |lua, _| check_or_stop(lua))?;
    let coroutines = lua.named_registry_value::<Table>(COROUTINES)?;
    for pair in coroutines.pairs::<Thread, bool>() {
        let (coroutine, _) = pair?;
        if coroutine.status() == ThreadStatus::Normal {
            coroutine.set_hook(every, stop)?;
        }
    }
    Err(mlua::Error::runtime(error))
}

fn check_run() -> Outcome<()> {
    WATCH.with_borrow_mut(|watch| {
        let watch = watch.as_mut().ok_or(KILLED_REPLY)?;
        let limit = SETTINGS[measures::BUSY].get() as u64;
        let limit = Duration::from_millis(limit);
        let time = watch.start.elapsed();
        if time >= watch.end {
            watch.stage.store(KILLED, Relaxed);
        }
        let can_be_long = !limit.is_zero() && watch.end == Duration::MAX;
        if can_be_long && time >= limit + HANDOVER_PAUSE * watch.handovers {
            if watch.handovers == 0
                && let Ok(mut runs) = LONG_RUNS.lock()
            {
                runs.push(Long {
                    start: watch.start,
                    stage: watch.stage.clone(),
                    function: watch.function.take(),
                });
                note_long(&runs);
            }
            watch.handovers += 1;
            block_in_place(|| thread::sleep(HANDOVER));
        }
        let is_killed = watch.stage.load(Relaxed) == KILLED;
        (!is_killed).then_some(()).ok_or(KILLED_REPLY)
    })
}

fn search_text(
    lua: &Lua,
    (kind, text, pattern, start): (mlua::LuaString, mlua::LuaString, mlua::LuaString, f64),
) -> mlua::Result<(bool, Value, Option<usize>, Option<Table>)> {
    let (kind, text, pattern) = (kind.as_bytes(), text.as_bytes(), pattern.as_bytes());
    let from = (start as usize).saturating_sub(1).min(text.len());
    let mut search = Search::new(&text, &pattern, check_run);
    let found = if *kind == *b"plain" || *kind == *b"find" && search.is_plain() {
        search.find_plain(from)
    } else {
        search.cut_pattern();
        let first = search.pattern.strip_prefix(b"^");
        let first = first.filter(|_| *kind != *b"gmatch");
        search.pattern = first.unwrap_or(search.pattern);
        search.find(from, first.is_some())
    };
    let found = found.and_then(|found| {
        let parts = search.parts();
        let parts = if *kind == *b"gsub" {
            Ok(parts.unwrap_or_default())
        } else {
            parts
        };
        Ok(found.zip(Some(parts?)))
    });
    let ((start, end), mut parts) = match found {
        Err(error) => {
            check_or_stop(lua)?;
            return Ok((false, error.into_lua(lua)?, None, None));
        }
        Ok(None) => return Ok((true, Value::Nil, None, None)),
        Ok(Some(found)) => found,
    };
    if parts.is_empty() && *kind != *b"find" && *kind != *b"plain" {
        parts.push(Part::Text(&text[start..end]));
    }
    let captures = lua.create_table_with_capacity(parts.len(), 0)?;
    for part in parts {
        match part {
            Part::Place(place) => captures.raw_push(place)?,
            Part::Text(text) => captures.raw_push(lua.create_string(text)?)?,
        }
    }
    Ok((true, (start + 1).into_lua(lua)?, Some(end), Some(captures)))
}

impl Run<'_> {
    fn call_counted(&mut self, request: Vec<Key>) -> Result<Vec<u8>, String> {
        let name = request.first().map(|first| first.to_ascii_uppercase());
        let place = calls::find_place(&name.unwrap_or_default(), &request);
        let answer = self.call(request);
        self.tally.note(place, &answer);
        answer
    }

    fn call(&mut self, mut request: Vec<Key>) -> Result<Vec<u8>, String> {
        let first = request
            .first()
            .ok_or("ERR Please specify at least one argument for this call")?;
        let name = first.to_ascii_uppercase();
        let name = &*name;
        if REFUSED_COMMANDS.contains(&name) {
            return Err(NOT_ALLOWED.into());
        }
        let command = commands::find(name).ok_or("ERR Unknown command called from script")?;
        if !command.1.contains(&request.len()) {
            return Err("ERR Wrong number of args calling command from script".into());
        }
        let is_cluster_change = name == b"CLUSTER"
            && (request[1].eq_ignore_ascii_case(b"RESET")
                || request.len() == 3 && request[1].eq_ignore_ascii_case(b"REPLICATE"));
        if is_cluster_change {
            return Err(NOT_ALLOWED.into());
        }
        if cluster::is_on()
            && let Some(keys) = commands::find_valid_keys(name, &request)
        {
            let keys: Vec<_> = keys.collect();
            let changes_data = commands::is_write(name);
            let is_reading = self.client.is_reading;
            let checked =
                cluster::check_keys(name, &keys, true, is_reading, changes_data, self.held);
            checked.ok_or(LOCK_MISSED)?.map_err(|_| NOT_LOCAL)?;
            let slot = keys.first().map(|key| find_slot(key)).or(self.slot);
            let is_other = self.in_one_slot && self.slot.is_some() && slot != self.slot;
            (!is_other).then_some(()).ok_or(OTHER_SLOT)?;
            self.slot = slot;
        }
        if self.reads_only && SPREADING_COMMANDS.contains(&name) {
            return Err(ONLY_READS.into());
        }
        if commands::is_write(name) && !commands::is_help(name, &request) {
            self.check_write(name, &request)?;
        }
        self.note_shards(name, &request);
        let mut reply = Vec::new();
        measures::show_line(self.client, self.client.database, self.client.address);
        let inner = measures::watch_inner(name, &request, 0, self.client);
        self.client.protocol = self.protocol.load(Relaxed).into();
        let answered = if name == b"SELECT" {
            let selected = select(&request[1]).map(|database| self.held.database = database);
            reply.extend(selected.err().unwrap_or("+OK\r\n").as_bytes());
            Some(())
        } else {
            crate::run(name, &mut request, self.client, self.held, &mut reply)
        };
        if let Some(inner) = inner.filter(|_| answered.is_some()) {
            measures::show_line(self.client, self.held.database, "lua");
            inner.note(name, &request, self.client, reply.len());
        }
        answered.map(|()| reply).ok_or(LOCK_MISSED.into())
    }

    fn check_write(&self, name: &[u8], request: &[Key]) -> Result<(), &'static str> {
        let is_first = self.stage.load(Relaxed) == RUNS;
        if self.is_full && is_first && commands::needs_room(name, request) {
            return Err(OUT_OF_MEMORY.trim_start_matches('-').trim_end());
        }
        if self.reads_only {
            return Err(ONLY_READS);
        }
        if replicas::is_following() {
            return Err(replicas::READ_ONLY.trim_start_matches('-').trim_end());
        }
        let limit = MEMORY_LIMIT.load(Relaxed);
        let added = ENTRY_MEMORY + request.iter().map(|part| part.len()).sum::<usize>();
        let removes = limit > 0 && !KEEPS_DATA.load(Relaxed);
        let is_full = removes && STORED.0.load(Relaxed) + added > limit + limit / 4;
        if is_full && !SHRINKING_COMMANDS.contains(&name) {
            return Err(OUT_OF_MEMORY.trim_start_matches('-').trim_end());
        }
        let before = self.stage.compare_exchange(RUNS, WROTE, Relaxed, Relaxed);
        (before != Err(KILLED)).then_some(()).ok_or(KILLED_REPLY)
    }

    fn note_shards(&mut self, name: &[u8], request: &[Key]) {
        let databases = keys::find_databases(name, request, self.held.database);
        self.strays |= match commands::find_shards(name, request) {
            Some(Shards::Certain(shards)) => databases.iter().any(|database| {
                let mut numbers = shards.iter().map(|shard| database * SHARDS + shard);
                numbers.any(|number| !self.declared.contains(&number))
            }),
            shards => matches!(shards, Some(Shards::All)),
        };
    }
}

fn list(lua: &Lua, values: &[Key]) -> mlua::Result<Table> {
    run_raw(lua, (), |state| unsafe {
        ffi::lua_createtable(state, values.len() as _, 0);
        for (place, value) in values.iter().enumerate() {
            push_text(state, value);
            ffi::lua_rawseti(state, -2, place as i64 + 1);
        }
        Ok(())
    })
}

fn wrap(lua: &Lua, name: &str, value: impl IntoLua) -> mlua::Result<Value> {
    let table = lua.create_table()?;
    table.raw_set(name, value)?;
    Ok(Value::Table(table))
}

unsafe fn wrap_last(state: *mut lua_State, name: &CStr) {
    unsafe {
        ffi::lua_newtable(state);
        ffi::lua_insert(state, -2);
        ffi::lua_setfield(state, -2, name.as_ptr());
    }
}

unsafe fn push_text(state: *mut lua_State, text: &[u8]) {
    unsafe { ffi::lua_pushlstring(state, text.as_ptr().cast(), text.len()) };
}

fn read_line<'a>(rest: &mut &'a [u8]) -> (u8, &'a [u8], f64) {
    let end = rest.iter().position(|byte| *byte == b'\r');
    let (line, after) = rest.split_at(end.unwrap_or(0));
    let (kind, text) = line.split_first().unwrap_or((&b'_', b""));
    *rest = after.get(2..).unwrap_or_default();
    let number = str::from_utf8(text)
        .ok()
        .and_then(|text| text.parse::<f64>().ok());
    (*kind, text, number.unwrap_or_default())
}

unsafe fn push_reply(state: *mut lua_State, rest: &mut &[u8]) {
    let (kind, text, count) = read_line(rest);
    unsafe {
        ffi::luaL_checkstack(state, 4, c"".as_ptr());
        match kind {
            b'+' | b'-' => {
                push_text(state, text);
                wrap_last(state, [c"ok", c"err"][usize::from(kind == b'-')]);
            }
            b':' | b',' => {
                ffi::lua_pushnumber(state, count);
                if kind == b',' {
                    wrap_last(state, c"double");
                }
            }
            b'$' | b'*' if count < 0.0 => ffi::lua_pushboolean(state, 0),
            b'$' => {
                let (text, after) = rest.split_at_checked(count as usize).unwrap_or_default();
                *rest = after.get(2..).unwrap_or_default();
                push_text(state, text);
            }
            b'*' => push_list(state, rest, count as usize),
            b'%' | b'~' => {
                push_fields(state, rest, count as usize, kind == b'%');
                wrap_last(state, [c"set", c"map"][usize::from(kind == b'%')]);
            }
            _ => ffi::lua_pushnil(state),
        }
    }
}

unsafe fn push_list(state: *mut lua_State, rest: &mut &[u8], count: usize) {
    unsafe {
        ffi::lua_newtable(state);
        for place in 1..=count {
            push_reply(state, rest);
            ffi::lua_rawseti(state, -2, place as _);
        }
    }
}

unsafe fn push_fields(state: *mut lua_State, rest: &mut &[u8], count: usize, is_map: bool) {
    unsafe {
        ffi::lua_newtable(state);
        for _ in 0..count {
            push_reply(state, rest);
            ffi::lua_pushboolean(state, 1);
            if is_map {
                ffi::lua_pop(state, 1);
                push_reply(state, rest);
            }
            ffi::lua_rawset(state, -3);
        }
    }
}

fn read_reply(lua: &Lua, mut reply: &[u8]) -> mlua::Result<Value> {
    let mut rest = reply;
    match read_line(&mut rest) {
        (b':', _, count) => Ok(Value::Number(count)),
        (b'$', _, count) if count < 0.0 => Ok(Value::Boolean(false)),
        (b'$', ..) => {
            let text = rest.strip_suffix(b"\r\n").unwrap_or(rest);
            Ok(Value::String(lua.create_string(text)?))
        }
        _ => run_raw(lua, (), |state| unsafe {
            push_reply(state, &mut reply);
            Ok(())
        }),
    }
}

unsafe fn read_word(state: *mut lua_State) -> Option<Key> {
    match unsafe { ffi::lua_type(state, -1) } {
        ffi::LUA_TSTRING => Some(unsafe { read_raw_text(state, -1) }.into()),
        ffi::LUA_TNUMBER => {
            let mut shown = [0; 32];
            let start = shown.as_mut_ptr().cast();
            let number = unsafe { ffi::lua_tonumber(state, -1) };
            let length = unsafe { libc::snprintf(start, shown.len(), c"%.17g".as_ptr(), number) };
            Some(shown[..length as usize].into())
        }
        _ => None,
    }
}

fn read_request(lua: &Lua, words: Table, count: usize) -> mlua::Result<Option<Vec<Key>>> {
    let mut request = Vec::with_capacity(count);
    run_raw::<()>(lua, words, |state| unsafe {
        for place in 1..=count {
            ffi::lua_rawgeti(state, 1, place as _);
            request.extend(read_word(state));
            ffi::lua_pop(state, 1);
        }
        Ok(())
    })?;
    Ok((request.len() == count).then_some(request))
}

fn join_lines(text: &[u8]) -> Vec<u8> {
    let bytes = text.iter();
    let bytes = bytes.map(|byte| if b"\r\n".contains(byte) { b' ' } else { *byte });
    bytes.collect()
}

fn write_line(kind: u8, text: &[u8], reply: &mut Vec<u8>) {
    reply.push(kind);
    reply.extend(join_lines(text));
    reply.extend(b"\r\n");
}

fn write_value(
    value: &Value,
    protocol: i64,
    depth: usize,
    tables: &Cell<usize>,
    reply: &mut Vec<u8>,
) -> mlua::Result<()> {
    match value {
        Value::String(text) => {
            bulk(&text.as_bytes(), reply);
        }
        Value::Integer(number) => write!(reply, ":{number}\r\n")?,
        Value::Number(number) => write!(reply, ":{}\r\n", *number as i64)?,
        Value::Boolean(true) => reply.extend(b":1\r\n"),
        Value::Table(table) => {
            let is_small = depth > 0 && tables.get() > 0;
            let error = mlua::Error::runtime(TOO_DEEP);
            is_small.then_some(()).ok_or(error)?;
            tables.set(tables.get() - 1);
            write_table(table, protocol, depth - 1, tables, reply)?
        }
        _ => missing(protocol, reply),
    }
    Ok(())
}

fn write_table(
    table: &Table,
    protocol: i64,
    depth: usize,
    tables: &Cell<usize>,
    reply: &mut Vec<u8>,
) -> mlua::Result<()> {
    for (name, kind) in [("err", b'-'), ("ok", b'+')] {
        if let Value::String(text) = table.raw_get(name)? {
            let text = text.as_bytes();
            let mut shown = &*text;
            while kind == b'-'
                && let [rest @ .., b'\r' | b'\n'] = shown
            {
                shown = rest;
            }
            write_line(kind, shown, reply);
            return Ok(());
        }
    }
    if let Some(number) = script_libraries::number(&table.raw_get("double")?) {
        let text = number.to_string();
        if protocol == 3 {
            write_line(b',', text.as_bytes(), reply);
        } else {
            bulk(text.as_bytes(), reply);
        }
        return Ok(());
    }
    for (name, is_map) in [("map", true), ("set", false)] {
        if let Value::Table(values) = table.raw_get(name)? {
            let (mut count, mut parts) = (0, Vec::new());
            for pair in values.pairs::<Value, Value>() {
                let (key, value) = pair?;
                write_value(&key, protocol, depth, tables, &mut parts)?;
                if is_map {
                    write_value(&value, protocol, depth, tables, &mut parts)?;
                }
                count += 1;
            }
            match (protocol, is_map) {
                (3, true) => write!(reply, "%{count}\r\n")?,
                (3, false) => write!(reply, "~{count}\r\n")?,
                _ => write!(reply, "*{}\r\n", count * (1 + usize::from(is_map)))?,
            }
            reply.extend(parts);
            return Ok(());
        }
    }
    if let Value::String(text) = table.raw_get("big_number")? {
        let text = join_lines(&text.as_bytes());
        if protocol == 3 {
            write_line(b'(', &text, reply);
        } else {
            bulk(&text, reply);
        }
        return Ok(());
    }
    if let Value::Table(parts) = table.raw_get("verbatim_string")? {
        let format = parts.raw_get::<mlua::LuaString>("format")?;
        let text = parts.raw_get::<mlua::LuaString>("string")?;
        if protocol == 3 {
            let format = [&*format.as_bytes(), b"   "].concat();
            let whole = [&format[..3], b":", &*text.as_bytes()].concat();
            write!(reply, "={}\r\n", whole.len())?;
            reply.extend(whole);
            reply.extend(b"\r\n");
        } else {
            bulk(&text.as_bytes(), reply);
        }
        return Ok(());
    }
    let (mut count, mut parts) = (0, Vec::new());
    loop {
        let value = table.raw_get::<Value>(count + 1)?;
        if value.is_nil() {
            break;
        }
        write_value(&value, protocol, depth, tables, &mut parts)?;
        count += 1;
    }
    write!(reply, "*{count}\r\n")?;
    reply.extend(parts);
    Ok(())
}
