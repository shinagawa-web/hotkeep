use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::error::Error;
use std::ffi::{CStr, c_void};
use std::hint::spin_loop;
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};
use std::{mem, thread};

use mlua::chunk::ChunkMode;
use mlua::debug::Debug;
use mlua::thread::ThreadStatus;
use mlua::{
    Function, HookTriggers, IntoLua, LightUserData, Lua, LuaOptions, StdLib, Table, Thread, Value,
    VmState, ffi, lua_State,
};
use tokio::runtime::Handle;
use tokio::task::block_in_place;

use crate::calls::{self, Tally};
use crate::clients::Client;
use crate::commands::{self, Command, Shards};
use crate::lua_patterns::{Part, Search};
use crate::measures::{self, SETTINGS};
use crate::parts::write;
use crate::script_libraries::read_raw_text;
use crate::slots::find_slot;
use crate::sorted_set::{reply_score, with_text};
use crate::{
    ENTRY_MEMORY, Key, Locks, MEMORY_LIMIT, NOT_A_NUMBER, NOT_AWAITED, OUT_OF_MEMORY, Outcome,
    POLICY, REDIS_VERSION, SHARDS, SPINS, TURN, bulk, change_texts, cluster, counted,
    database_count, find_shard, functions, hash_key, is_full, keys, listening, migrate, missing,
    operating, parse_number, read_buffered, renamed, replicas, rights, script_keys,
    script_libraries, select, shorten, split_words, takes_all, wait_for,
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
const TRY_LATER: &str = "TRYAGAIN Script changes a key that is being moved";
const NO_CLUSTER: &str = "-ERR Can not run script on cluster, 'no-cluster' flag is set.\r\n";
const NOT_ALLOWED: &str = "ERR This Valkey command is not allowed from script";
const NOT_LOCAL: &str = "ERR Attempted to access a non local key in a cluster node";
const ONLY_READS: &str = "ERR Write commands are not allowed from read-only scripts.";
const WRONG_NUMBER: &str = "ERR Wrong number of args calling command from script";
const OTHER_SLOT: &str = "ERR Script attempted to access keys that do not hash to the same slot";
const TOO_STALE: &str = "ERR Can not execute the command on a stale replica";
const WRONG_NUMBER_START: &[u8] = b"-ERR wrong number of arguments for '";
const LATE_SPINS: usize = 10_000_000;
const TOO_DEEP: &str = "-ERR reached lua stack limit\r\n";
const MEMORY: usize = 256 * 1024 * 1024;
const SMALL_GAIN: usize = 64 * 1024;
const DEPTH: usize = 100;
const TABLES: usize = 1_000_000;
const KEPT: usize = 1000;
const KEPT_OF_EVAL: usize = 500;
const HASHES: usize = 100;
const SCRIPT_MEMORY: usize = 700;
const HASH_LENGTH: usize = 40;
const SHORT_TEXT: usize = 1000;
const ROOM_STEPS: usize = 4;
const SHORT_REPLY: usize = 1024 * 1024;
const REPLY_ROOM: usize = 64;
const EXACT_DIGITS: usize = 15;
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
    b"BGREWRITEAOF",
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
const MISSING_SUBCOMMANDS: [(&[u8], &[&[u8]]); 4] = [
    (b"CONFIG", &[b"REWRITE"]),
    (b"LATENCY", &[b"GRAPH"]),
    (b"MODULE", &[b"LOAD", b"LOADEX", b"UNLOAD"]),
    (b"SCRIPT", &[b"DEBUG"]),
];
const SPREADING_COMMANDS: &[&[u8]] = &[b"PFCOUNT", b"PUBLISH", b"SPUBLISH"];
const SHRINKING_COMMANDS: &[&[u8]] = &[
    b"BLPOP",
    b"BRPOP",
    b"BZPOPMAX",
    b"BZPOPMIN",
    b"CLUSTER",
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

const OPENING_COMMANDS: [&[u8]; 4] = [b"COPY", b"MOVE", b"SELECT", b"SWAPDB"];

const UNKNOWN: u8 = 0;
const KEEPS: u8 = 1;
const STRAYS: u8 = 2;

const RUNS: u8 = 0;
const WROTE: u8 = 1;
const KILLED: u8 = 2;

pub static AWAITED: AtomicUsize = AtomicUsize::new(NOT_AWAITED);
pub static WERE_RUN: AtomicBool = AtomicBool::new(false);
pub static WORKERS: OnceLock<Vec<Handle>> = OnceLock::new();
static LONG: AtomicUsize = AtomicUsize::new(0);
static LONG_FUNCTION: AtomicBool = AtomicBool::new(false);
static LONG_RUNS: Mutex<Vec<Long>> = Mutex::new(Vec::new());
static SCRIPTS: LazyLock<Mutex<Scripts>> = LazyLock::new(Mutex::default);
static LUA_MEMORY: Mutex<Vec<Weak<AtomicUsize>>> = Mutex::new(Vec::new());

thread_local! {
    pub static REFUSED: Cell<bool> = const { Cell::new(false) };
    static TIME: Cell<Option<Duration>> = const { Cell::new(None) };
    static PLACE: RefCell<Option<String>> = const { RefCell::new(None) };
    static WATCH: RefCell<Option<Watch>> = const { RefCell::new(None) };
    static RUN: Cell<*mut c_void> = const { Cell::new(ptr::null_mut()) };
    static KNOWN: RefCell<BTreeMap<Key, String>> = const { RefCell::new(BTreeMap::new()) };
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static NAMED: Cell<Named> = Cell::default();
}

pub struct Script {
    text: Key,
    pub reads_only: bool,
    may_write: bool,
    in_one_slot: bool,
    not_in_cluster: bool,
    ignores_limit: bool,
    runs_when_stale: bool,
    adds_data: bool,
    names_all_keys: bool,
    habit: AtomicU8,
}

struct Known {
    script: Arc<Script>,
    used: Option<u64>,
}

#[derive(Default)]
struct Scripts {
    known: BTreeMap<String, Known>,
    of_eval: BTreeMap<u64, String>,
    uses: u64,
}

type Call = (String, Vec<Key>);

struct Long {
    start: Instant,
    stage: Arc<AtomicU8>,
    function: Option<Call>,
}

struct Watch {
    start: Instant,
    function: Option<Vec<u8>>,
    handovers: u32,
    end: Duration,
    stage: Arc<AtomicU8>,
}

pub struct State {
    lua: Lua,
    start: Function,
    load: Function,
    fields: [mlua::LuaString; 7],
    compiled: BTreeMap<String, Function>,
    protocol: Arc<AtomicU8>,
    memory: Arc<AtomicUsize>,
    collected: usize,
}

struct Answer<'a> {
    protocol: i64,
    shows_booleans: bool,
    tables: Cell<usize>,
    fields: &'a [mlua::LuaString; 7],
}

struct Caller {
    push_answer: Function,
}

type Reply = Result<Vec<u8>, String>;

#[derive(Default)]
struct Named {
    word: Key,
    name: Vec<u8>,
    place: Option<usize>,
    command: Option<Command>,
    is_refused: bool,
    is_write: bool,
    has_one_key: bool,
}

struct Run<'a> {
    client: &'a mut Client,
    held: &'a mut Locks,
    declared: &'a [usize],
    reads_only: bool,
    is_full: bool,
    in_one_slot: bool,
    first_slot: Option<usize>,
    slot: Option<usize>,
    is_bound: bool,
    strays: bool,
    may_stray: bool,
    has_changed: bool,
    stage: Arc<AtomicU8>,
    protocol: Arc<AtomicU8>,
    tally: Tally,
    named: Named,
    answer: thread::Result<Reply>,
}

pub type Found = (String, Arc<Script>);
pub type Loaded<T> = Result<T, Box<dyn Error>>;

struct LongRun(Arc<AtomicU8>);

pub struct Frozen(Option<Duration>);

impl Script {
    pub fn new(
        text: &[u8],
        function: Option<&[u8]>,
        has_flags: bool,
        has: impl Fn(&str) -> bool,
    ) -> Script {
        Script {
            text: text.into(),
            reads_only: has("no-writes"),
            may_write: has_flags && !has("no-writes"),
            in_one_slot: has_flags && !has("allow-cross-slot-keys"),
            not_in_cluster: has("no-cluster"),
            ignores_limit: has("allow-oom"),
            runs_when_stale: has("allow-stale"),
            adds_data: has_flags && !has("allow-oom") && !has("no-writes"),
            names_all_keys: script_keys::keeps_to_keys(skip_first_line(text), function),
            habit: AtomicU8::new(UNKNOWN),
        }
    }

    fn memory(&self) -> usize {
        SCRIPT_MEMORY + 2 * self.text.len()
    }

    fn expected_habit(&self) -> u8 {
        match self.habit.load(Relaxed) {
            UNKNOWN if self.names_all_keys => KEEPS,
            habit => habit,
        }
    }
}

impl Scripts {
    fn get(&self, hash: &str) -> Option<Arc<Script>> {
        self.known.get(hash).map(|known| known.script.clone())
    }

    fn note_use(&mut self, hash: &str) {
        let used = self
            .known
            .get_mut(hash)
            .and_then(|known| known.used.as_mut());
        if let Some(used) = used.filter(|used| **used != self.uses)
            && let Some(hash) = self.of_eval.remove(used)
        {
            self.uses += 1;
            *used = self.uses;
            self.of_eval.insert(self.uses, hash);
        }
    }

    fn keep(&mut self, hash: &str) -> Outcome<()> {
        let known = self.known.get_mut(hash);
        if let Some(known) = known.filter(|known| known.used.is_some()) {
            change_texts(0, known.script.memory(), true)?;
            let used = known.used.take();
            used.and_then(|used| self.of_eval.remove(&used));
        }
        Ok(())
    }

    fn find_used(&mut self, hash: &str, stays: bool) -> Outcome<Option<Arc<Script>>> {
        if stays {
            self.keep(hash)?;
        } else {
            self.note_use(hash);
        }
        Ok(self.get(hash))
    }

    fn add(&mut self, hash: &str, script: Arc<Script>, stays: bool) -> Outcome<()> {
        let is_new = !self.known.contains_key(hash);
        if is_new {
            self.uses += 1;
            let used = Some(self.uses);
            self.known.insert(hash.into(), Known { script, used });
            self.of_eval.insert(self.uses, hash.into());
        }
        let kept = if stays { self.keep(hash) } else { Ok(()) };
        let left = match kept {
            Err(_) if is_new => self.of_eval.pop_last(),
            _ if self.of_eval.len() > KEPT_OF_EVAL => self.of_eval.pop_first(),
            _ => None,
        };
        left.and_then(|(_, hash)| self.known.remove(&hash));
        kept
    }

    fn flush(&mut self) -> Outcome<()> {
        let known = mem::take(self).known.into_values();
        let kept = known.filter(|known| known.used.is_none());
        let memory = kept.map(|known| known.script.memory()).sum();
        change_texts(memory, 0, false)
    }
}

impl Drop for Frozen {
    fn drop(&mut self) {
        TIME.set(self.0);
    }
}

impl Drop for LongRun {
    fn drop(&mut self) {
        TIME.set(None);
        RUN.set(ptr::null_mut());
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

pub fn freeze_time() -> Frozen {
    let before = TIME.get();
    TIME.set(before.or_else(|| SystemTime::UNIX_EPOCH.elapsed().ok()));
    Frozen(before)
}

pub fn frozen_time() -> Option<Duration> {
    TIME.get()
}

pub fn add_up(text: &[u8]) -> [u32; 5] {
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
    state
}

pub fn show_digits(numbers: [u32; 5]) -> String {
    let bytes = numbers.into_iter().flat_map(u32::to_be_bytes);
    let digits = bytes.flat_map(|byte| [byte >> 4, byte & 15]);
    digits
        .map(|digit| char::from(b"0123456789abcdef"[usize::from(digit)]))
        .collect()
}

pub fn sha1(text: &[u8]) -> String {
    show_digits(add_up(text))
}

fn find_hash(text: &[u8]) -> String {
    if text.len() > SHORT_TEXT {
        return sha1(text);
    }
    KNOWN.with_borrow_mut(|known| {
        if let Some(hash) = known.get(text) {
            return hash.clone();
        }
        let is_full = known.len() == HASHES;
        known.retain(|_, _| !is_full);
        let hash = sha1(text);
        known.insert(text.into(), hash.clone());
        hash
    })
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
        let is_allowed = lua.create_function(|_, words: Vec<mlua::LuaString>| {
            let words: Vec<_> = words.iter().map(|word| (*word.as_bytes()).into()).collect();
            let run = unsafe { RUN.get().cast::<Run>().as_ref() };
            Ok(run.is_none_or(|run| rights::may_run(run.client, &words, run.held.database)))
        })?;
        lua.globals().set("isallowed", is_allowed)?;
        let native = unsafe { lua.create_c_function(make_native) }?;
        lua.globals().set("native", native)?;
        let place = lua.create_function(|lua, ()| Ok(find_place(lua)))?;
        lua.globals().set("findplace", place)?;
        lua.globals().set("ownversion", env!("CARGO_PKG_VERSION"))?;
        lua.globals().set("redisversion", REDIS_VERSION)?;
        lua.globals().set("sha1hex", hash)?;
        lua.globals().set("setresp", set_protocol)?;
        let caller = Caller {
            push_answer: unsafe { lua.create_c_function(push_answer) }?,
        };
        let read = lua.create_function(move |lua, ()| caller.read_answer(lua))?;
        lua.globals().set("readanswer", read)?;
        let run_short = unsafe { lua.create_c_function(run_short) }?;
        lua.globals().set("runshort", run_short)?;
        let push_lists = unsafe { lua.create_c_function(push_lists) }?;
        lua.globals().set("pushlists", push_lists)?;
        script_libraries::add(&lua)?;
        let (start, load) = lua
            .load(include_str!("scripts.lua"))
            .set_name(OWN_CHUNK)
            .eval()?;
        let fields = [
            lua.create_string("err")?,
            lua.create_string("ok")?,
            lua.create_string("double")?,
            lua.create_string("map")?,
            lua.create_string("set")?,
            lua.create_string("big_number")?,
            lua.create_string("verbatim_string")?,
        ];
        check_often(&lua)?;
        Ok(State {
            fields,
            lua,
            start,
            load,
            compiled: BTreeMap::new(),
            protocol,
            memory: share_memory(),
            collected: 0,
        })
    }

    fn note_memory(&self) {
        self.memory.store(self.lua.used_memory(), Relaxed);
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
        watch(stage.clone(), None, Instant::now(), LOAD_LIMIT);
        let load = &self.load;
        let result = load.call::<(Option<Vec<Table>>, Option<mlua::LuaString>)>(library);
        let is_killed = stage.load(Relaxed) == KILLED;
        if is_killed {
            check_often(&self.lua)?;
            return Err(LOADS_TOO_LONG.into());
        }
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

fn share_memory() -> Arc<AtomicUsize> {
    let memory = Arc::default();
    let mut all = measures::hold(&LUA_MEMORY);
    all.retain(|other| other.strong_count() > 0);
    all.push(Arc::downgrade(&memory));
    memory
}

pub fn lua_memory() -> usize {
    let all = measures::hold(&LUA_MEMORY);
    let states = all.iter().filter_map(Weak::upgrade);
    states.map(|memory| memory.load(Relaxed)).sum()
}

pub fn count_known() -> Option<[usize; 2]> {
    let scripts = SCRIPTS.lock().ok()?;
    let sizes = scripts.known.values().map(|known| known.script.memory());
    Some([scripts.known.len(), sizes.sum()])
}

pub fn is_straying() -> bool {
    AWAITED.load(Relaxed) != NOT_AWAITED
}

pub fn use_state<T>(action: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with_borrow_mut(|state| {
        if state.is_none() {
            *state = State::new().ok();
        }
        let result = action(state.as_mut()?);
        state.as_ref()?.note_memory();
        state.take_if(|state| state.lua.used_memory() > MEMORY / 2);
        Some(result)
    })
}

fn is_stored(hash: &str) -> bool {
    let Some((_, name)) = hash.split_once(':') else {
        return SCRIPTS
            .lock()
            .is_ok_and(|known| known.known.contains_key(hash));
    };
    let found = functions::find(name.as_bytes(), false);
    found.is_some_and(|found| found.is_ok_and(|(known, _)| known == hash))
}

fn forget_removed(find_most: impl Fn(usize) -> usize) {
    STATE.with_borrow_mut(|state| {
        if let Some(state) = state {
            let before = state.compiled.len();
            state.compiled.retain(|hash, _| is_stored(hash));
            let has_grown = state.lua.used_memory() > find_most(state.collected);
            if has_grown || state.compiled.len() < before {
                collect(&state.lua);
                state.collected = state.lua.used_memory();
                state.note_memory();
            }
        }
    });
}

fn collect(lua: &Lua) {
    let mut before = usize::MAX;
    while lua.used_memory().saturating_add(SMALL_GAIN) < before {
        before = lua.used_memory();
        lua.gc_collect().unwrap_or_default();
    }
}

pub fn give_memory_back(is_empty: bool) {
    forget_removed(|collected| [collected.saturating_add(SMALL_GAIN), 0][usize::from(is_empty)]);
    for worker in WORKERS.get().into_iter().flatten() {
        worker.spawn(async { forget_removed(|_| usize::MAX) });
    }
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

fn find_known(name: &[u8], text: &[u8]) -> Option<Found> {
    match name {
        b"EVAL" | b"EVAL_RO" => find(find_hash(text).as_bytes())?,
        b"EVALSHA" | b"EVALSHA_RO" => find(text)?,
        _ => functions::find(text, false)?.ok(),
    }
}

pub fn adds_data(name: &[u8], text: &[u8]) -> bool {
    if [&b"EVAL"[..], b"EVAL_RO"].contains(&name) {
        return read_script(text).is_ok_and(|script| script.adds_data);
    }
    find_known(name, text).is_some_and(|(_, script)| script.adds_data)
}

pub fn is_write(name: &[u8], request: &[Key]) -> bool {
    if !commands::is_script(name) || request.len() < 3 {
        return false;
    }
    if replicas::find_refusal().is_none() && !cluster::is_down_for(request.get(3)) {
        return false;
    }
    let text = &request[1];
    if [&b"EVAL"[..], b"EVAL_RO"].contains(&name) {
        let is_allowed = |flags: Vec<String>| !flags.iter().any(|flag| flag == "no-writes");
        return text.starts_with(b"#!") && read_flags(text).is_ok_and(is_allowed);
    }
    find_known(name, text).is_some_and(|(_, script)| script.may_write)
}

pub fn may_write(name: &[u8]) -> bool {
    commands::is_script(name) && !name.ends_with(b"_RO")
}

pub fn may_change(name: &[u8], request: &[Key]) -> bool {
    if !may_write(name) || request.len() < 3 {
        return false;
    }
    !find_known(name, &request[1]).is_some_and(|(_, script)| script.reads_only)
}

pub fn may_spread(name: &[u8], request: &[Key]) -> bool {
    let reads_only = name == b"EVAL"
        && request.len() > 2
        && request[1].starts_with(b"#!")
        && read_flags(&request[1]).is_ok_and(|flags| flags.iter().any(|flag| flag == "no-writes"));
    !reads_only && may_change(name, request)
}

pub fn keeps_to_keys(name: &[u8], request: &[Key]) -> bool {
    let is_script = name.starts_with(b"EVAL") && request.len() > 2;
    let known = is_script.then(|| find_known(name, &request[1])).flatten();
    known.is_some_and(|(_, script)| script.names_all_keys)
}

fn read_script(text: &[u8]) -> Result<Script, String> {
    let has_flags = text.starts_with(b"#!");
    let flags = has_flags.then(|| read_flags(text)).transpose()?;
    let flags = flags.unwrap_or_default();
    Ok(Script::new(text, None, has_flags, |wanted| {
        flags.iter().any(|flag| flag == wanted)
    }))
}

fn load(text: &[u8], stays: bool) -> Option<Result<Found, Vec<u8>>> {
    let hash = find_hash(text);
    let known = SCRIPTS.lock().ok()?.find_used(&hash, stays);
    if let Some(known) = known.transpose() {
        return Some(known.map(|script| (hash, script)).map_err(Into::into));
    }
    let script = match read_script(text) {
        Ok(script) => Arc::new(script),
        Err(error) => return Some(Err(format!("-ERR {error}\r\n").into())),
    };
    if let Err(error) = use_state(|state| state.compile(&hash, text).map(drop))? {
        return Some(Err(error));
    }
    let mut scripts = SCRIPTS.lock().ok()?;
    let added = scripts.add(&hash, script.clone(), stays);
    drop(scripts);
    if let Err(error) = added {
        forget_removed(|_| usize::MAX);
        return Some(Err(error.into()));
    }
    Some(Ok((hash, script)))
}

fn find(hash: &[u8]) -> Option<Option<Found>> {
    let hash = str::from_utf8(hash).unwrap_or_default();
    let hash = hash.to_ascii_lowercase();
    let script = SCRIPTS.lock().ok()?.get(&hash);
    Some(script.map(|script| (hash, script)))
}

fn find_used(hash: &[u8]) -> Option<Option<Found>> {
    let found = find(hash)?;
    if let Some((hash, _)) = &found {
        SCRIPTS.lock().ok()?.note_use(hash);
    }
    Some(found)
}

fn is_flush_mode(modes: &[Key]) -> bool {
    match modes {
        [] => true,
        [mode] => mode.eq_ignore_ascii_case(b"SYNC") || mode.eq_ignore_ascii_case(b"ASYNC"),
        _ => false,
    }
}

pub fn manage(subcommand: &[u8], words: &[Key], replies: &mut Vec<u8>) -> Option<()> {
    match (subcommand, words) {
        (b"LOAD", [text]) => match load(text, true)? {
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
        (b"FLUSH", modes) if !is_flush_mode(modes) => {
            replies.extend(b"-ERR SCRIPT FLUSH only support SYNC|ASYNC option\r\n")
        }
        (b"FLUSH", _) => {
            SCRIPTS.lock().ok()?.flush().ok()?;
            give_memory_back(true);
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

pub fn lock_ahead(name: &[u8], request: &[Key], held: &mut Locks) -> Option<()> {
    let is_script = name.starts_with(b"EVAL") || name.starts_with(b"FCALL");
    if !cluster::is_on() || !is_script || request.len() < 2 {
        return Some(());
    }
    let known = find_known(name, &request[1]);
    let habit = known.map_or(UNKNOWN, |(_, script)| script.expected_habit());
    lock_before(habit, held)
}

fn try_turn() -> Option<MutexGuard<'static, ()>> {
    let turn = TURN.try_lock().ok();
    turn.is_none().then(spin_loop);
    turn
}

fn lock_before(habit: u8, held: &mut Locks) -> Option<()> {
    let locks_all = habit == UNKNOWN || measures::is_monitored();
    if locks_all || habit == STRAYS {
        held.turn = Some(wait_for(&TURN, false)??);
    }
    keys::lock_everything(database_count() * usize::from(locks_all), held)
}

fn find_missing(name: &[u8], text: &[u8]) -> Option<Option<&'static str>> {
    if name.starts_with(b"FCALL") {
        let is_missing = functions::find(text, false)?.is_err();
        return Some(is_missing.then_some(functions::NOT_FOUND));
    }
    let is_no_hash = name.starts_with(b"EVALSHA") && text.len() != HASH_LENGTH;
    Some(is_no_hash.then_some(NO_SCRIPT))
}

fn check_again(
    name: &[u8],
    names: &[Key],
    client: &Client,
    held: &mut Locks,
) -> Option<Option<String>> {
    let names: Vec<_> = names.iter().collect();
    let asked = [client.has_asked, false];
    let checked = cluster::check_keys(name, &names, asked, client.is_reading, false, held)?;
    Some(checked.err().filter(|error| error != cluster::HELD_BACK))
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
            let error = find_missing(name, text)?.unwrap_or(error);
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    let found = if is_function {
        functions::find(text, name.ends_with(b"_RO"))?
    } else if name.starts_with(b"EVALSHA") {
        find_used(text)?.ok_or_else(|| NO_SCRIPT.into())
    } else {
        load(text, false)?
    };
    let (hash, script) = match found {
        Ok(found) => found,
        Err(error) => {
            replies.extend(error);
            return Some(());
        }
    };
    if script.may_write && name.ends_with(b"_RO") {
        replies.extend(functions::NOT_READ_ONLY.as_bytes());
        return Some(());
    }
    if !script.runs_when_stale && replicas::is_stale() {
        replies.extend(replicas::STALE.as_bytes());
        return Some(());
    }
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
    let mut declared: Vec<_> = declared.collect();
    declared.sort_unstable();
    declared.dedup();
    let (database, in_multi, protocol) = (held.database, held.in_multi, client.protocol);
    let mut result = None;
    let mut expected = script.expected_habit();
    let mut is_again = false;
    while result.is_none() {
        let habit = script.habit.load(Relaxed);
        if held.is_free() && held.turn.is_none() {
            lock_before(expected, held)?;
        }
        if !in_multi {
            keys::lock_sorted(declared.iter().copied(), held)?;
        }
        if is_again && let Some(error) = check_again(name, names, client, held)? {
            replies.extend(error.as_bytes());
            return Some(());
        }
        (held.in_multi, held.in_script, held.missed) = (true, true, false);
        let stage = Arc::new(AtomicU8::new(RUNS));
        let slot = names
            .first()
            .filter(|_| cluster::is_on())
            .map(|key| find_slot(key));
        let mut run = Run {
            client,
            held,
            declared: &declared,
            reads_only,
            is_full,
            in_one_slot: script.in_one_slot && cluster::is_on(),
            first_slot: slot,
            slot,
            is_bound: true,
            strays: false,
            may_stray: !script.names_all_keys,
            has_changed: false,
            stage: stage.clone(),
            protocol: stage.clone(),
            tally: Tally::new(),
            named: NAMED.take(),
            answer: Ok(Ok(Vec::new())),
        };
        let function = is_function.then(|| write(&request[0], request));
        let reply =
            use_state(|state| start(state, &hash, &script, names, values, function, &mut run));
        let (strays, has_changed, tally) = (run.strays, run.has_changed, run.tally);
        NAMED.set(run.named);
        let missed = held.missed;
        let strays = strays || missed;
        client.protocol = protocol;
        held.database = database;
        (held.in_multi, held.in_script, held.missed) = (in_multi, false, false);
        held.let_go();
        held.delay = held.delay.filter(|_| in_multi);
        if habit != STRAYS {
            script
                .habit
                .store([KEEPS, STRAYS][usize::from(strays)], Relaxed);
        }
        expected = STRAYS;
        is_again = cluster::is_on();
        if !missed | in_multi | has_changed {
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
    function: Option<Vec<u8>>,
    run: &mut Run,
) -> Option<Vec<u8>> {
    let script = state.compile(hash, &script.text).ok()?;
    state.protocol.store(2, Relaxed);
    run.protocol = state.protocol.clone();
    let stage = run.stage.clone();
    TIME.set(SystemTime::UNIX_EPOCH.elapsed().ok());
    let long = LongRun(stage.clone());
    let killed = [KILLED_REPLY, KILLED_FUNCTION][usize::from(function.is_some())];
    watch(stage.clone(), function, run.tally.started, Duration::MAX);
    let protocol = run.client.protocol;
    RUN.set(ptr::from_mut(run).cast());
    let result = run_script(state, script, [names, values], protocol);
    drop(long);
    if stage.load(Relaxed) == KILLED {
        check_often(&state.lua).ok()?;
        let place = PLACE.take().unwrap_or_default();
        return Some(format!("{killed} script: on {place}.\r\n").into());
    }
    Some(result.unwrap_or(TOO_DEEP.into()))
}

fn run_script(
    state: &State,
    script: Function,
    words: [&[Key]; 2],
    protocol: i64,
) -> mlua::Result<Vec<u8>> {
    make_room(&state.lua)?;
    let words = LightUserData(ptr::from_ref(&words).cast_mut().cast());
    let value = state.start.call::<Value>((script, words))?;
    let answer = Answer {
        protocol,
        shows_booleans: state.protocol.load(Relaxed) == 3,
        tables: Cell::new(TABLES),
        fields: &state.fields,
    };
    let mut reply = Vec::with_capacity(REPLY_ROOM);
    write_value(&value, &answer, DEPTH, &mut reply)?;
    Ok(reply)
}

fn watch(stage: Arc<AtomicU8>, function: Option<Vec<u8>>, start: Instant, end: Duration) {
    WATCH.set(Some(Watch {
        start,
        function,
        handovers: 0,
        end,
        stage,
    }));
}

fn check_often(lua: &Lua) -> mlua::Result<()> {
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

fn read_call(written: Vec<u8>) -> Option<Call> {
    let mut words = Vec::new();
    read_buffered(&written, &mut words)?;
    Some((String::from_utf8_lossy(&words[1]).into(), words))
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
                    function: watch.function.take().and_then(read_call),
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

fn make_room(lua: &Lua) -> mlua::Result<()> {
    let is_large = lua.used_memory() > MEMORY / 16;
    let steps = ROOM_STEPS * usize::from(is_large);
    (0..steps).try_for_each(|_| lua.create_table().map(drop))
}

impl Caller {
    fn read_answer(&self, lua: &Lua) -> mlua::Result<Value> {
        make_room(lua)?;
        let run = unsafe { RUN.get().cast::<Run>().as_mut() };
        let answer = &mut run.expect("a running script").answer;
        let answer = mem::replace(answer, Ok(Ok(Vec::new())));
        let Ok(answer) = answer.map_err(resume_unwind);
        match answer {
            Ok(reply) => {
                let reply = &*reply;
                let place = LightUserData(ptr::from_ref(&reply).cast_mut().cast());
                self.push_answer.call(place)
            }
            Err(error) => wrap(lua, "err", error),
        }
    }
}

impl Named {
    fn new(word: &[u8], request: &[Key]) -> Named {
        let name = word.to_ascii_uppercase();
        let command = commands::find(&name);
        let is_whole = command.is_some() && !commands::has_subcommands(&name);
        Named {
            word: word.into(),
            place: is_whole.then(|| calls::find_place(&name, request)),
            is_refused: REFUSED_COMMANDS.contains(&&*name),
            is_write: commands::is_write(&name),
            has_one_key: is_whole && commands::has_one_key(&name),
            command,
            name,
        }
    }
}

fn is_missing_here(name: &[u8], subcommand: &[u8]) -> bool {
    let mut missing = MISSING_SUBCOMMANDS.iter();
    missing.any(|(command, subcommands)| {
        let mut names = subcommands.iter();
        *command == name && names.any(|name| subcommand.eq_ignore_ascii_case(name))
    })
}

fn refuse(named: &Named, request: &[Key]) -> Reply {
    if let Some(error) = commands::find_unknown(&named.name, request) {
        let is_missing = is_missing_here(&named.name, &request[1]);
        return (!is_missing).then_some(error).ok_or(NOT_ALLOWED.into());
    }
    let is_wrong = named.command.is_some() && !commands::is_valid(&named.name, request);
    Err([NOT_ALLOWED, WRONG_NUMBER][usize::from(is_wrong)].into())
}

fn explain(error: &str, name: &[u8]) -> String {
    let name = String::from_utf8_lossy(name).to_ascii_lowercase();
    let start = "ERR Can not execute a";
    match error {
        cluster::DOWN => format!("{start} command '{name}' while the cluster is down"),
        cluster::ONLY_READS => {
            format!("{start} write command '{name}' while the cluster is down and readonly")
        }
        _ => NOT_LOCAL.into(),
    }
}

impl Run<'_> {
    fn call_counted(&mut self, mut request: Vec<Key>) -> Reply {
        renamed::restore(&mut request);
        let mut named = mem::take(&mut self.named);
        let word = request.first().map_or(&b""[..], |word| word);
        if *word != *named.word {
            named = Named::new(word, &request);
        }
        let place = named.place;
        let place = place.unwrap_or_else(|| calls::find_place(&named.name, &request));
        let answer = match self.held.missed {
            true => Err(LOCK_MISSED.into()),
            false => self.call(&named, &mut request),
        };
        if self.held.missed {
            self.has_changed |= self.stage.swap(KILLED, Relaxed) == WROTE;
        }
        self.tally.note(place, &answer);
        self.named = named;
        answer
    }

    fn keep_answer(&mut self, request: Vec<Key>) {
        self.answer = catch_unwind(AssertUnwindSafe(|| self.call_counted(request)));
    }

    fn short_answer(&self) -> Option<&[u8]> {
        let reply = self.answer.as_ref().ok()?.as_deref().ok()?;
        let is_plain = matches!(reply.first(), Some(b':' | b'$' | b'+'));
        (is_plain && reply.len() < SHORT_REPLY).then_some(reply)
    }

    fn call(&mut self, named: &Named, request: &mut [Key]) -> Reply {
        let name = &*named.name;
        let is_empty = request.is_empty();
        let error = "ERR Please specify at least one argument for this call";
        (!is_empty).then_some(()).ok_or(error)?;
        let is_open =
            commands::is_help(name, request) || operating::is_open_to_scripts(name, request);
        if named.is_refused && !is_open {
            return refuse(named, request);
        }
        let command = named.command.as_ref();
        let command = command.ok_or("ERR Unknown command called from script")?;
        if !command.1.contains(&request.len()) {
            return Err(WRONG_NUMBER.into());
        }
        let is_cluster_change = name == b"CLUSTER"
            && (request[1].eq_ignore_ascii_case(b"RESET")
                || request.len() > 2 && request[1].eq_ignore_ascii_case(b"REPLICATE"));
        if is_cluster_change {
            return Err(NOT_ALLOWED.into());
        }
        if let Some(error) = rights::refuse_in_script(self.client, request, self.held.database) {
            return Err(error);
        }
        self.check_room(name, request)?;
        if cluster::is_on()
            && let Some(keys) = commands::find_valid_keys(name, request)
        {
            let keys: Vec<_> = keys.collect();
            let binds = self.in_one_slot && !keys.is_empty();
            let is_bound = mem::replace(&mut self.is_bound, binds);
            let changes_data = commands::is_write(name);
            let is_reading = self.client.is_reading;
            let checked = cluster::check_keys(
                name,
                &keys,
                [self.client.has_asked, false],
                is_reading,
                changes_data,
                self.held,
            );
            let checked = checked.ok_or(LOCK_MISSED)?;
            let is_early = cluster::is_unheld(self.first_slot);
            let error = checked.err();
            let error = error.filter(|error| (error != cluster::HELD_BACK) | !is_early);
            error.map_or(Ok(()), |error| Err(explain(&error, name)))?;
            let slot = keys.first().map(|key| find_slot(key)).or(self.slot);
            let is_other = self.slot.is_some() && slot != self.slot;
            let is_strange = is_bound && is_other && slot.is_some_and(cluster::is_leaving);
            (!is_strange).then_some(()).ok_or(NOT_LOCAL)?;
            let is_held = migrate::holds(name, request, self.held);
            (!is_held).then_some(()).ok_or(TRY_LATER)?;
            let is_other = self.in_one_slot && is_other;
            let changes_data = named.is_write || SPREADING_COMMANDS.contains(&name);
            let is_refused = self.reads_only && changes_data;
            let refused = [OTHER_SLOT, ONLY_READS][usize::from(is_refused)];
            (!is_other).then_some(()).ok_or(refused)?;
            self.first_slot = self.first_slot.or(slot);
            self.slot = slot;
        }
        if self.reads_only && SPREADING_COMMANDS.contains(&name) {
            return Err(ONLY_READS.into());
        }
        let is_write = named.is_write || commands::changes_keys(name, request);
        if is_write || SPREADING_COMMANDS.contains(&name) {
            self.take_turn(self.may_stray).ok_or(LOCK_MISSED)?;
        }
        if is_write && !commands::is_help(name, request) {
            self.check_write(name, request)?;
        }
        if replicas::find_stale_refusal(name, request).is_some() {
            return Err(TOO_STALE.into());
        }
        if self.held.turn.is_some() && OPENING_COMMANDS.contains(&name) {
            keys::lock_tables([0].into(), self.held).ok_or(LOCK_MISSED)?;
        }
        self.note_shards(named, request).ok_or(LOCK_MISSED)?;
        let mut reply = Vec::with_capacity(REPLY_ROOM);
        let address = listening::Watched(self.client.address);
        measures::show_line(self.client, self.client.database, address);
        let inner = measures::watch_inner(name, request, 0, self.client);
        self.client.protocol = self.protocol.load(Relaxed).into();
        let answered = if name == b"SELECT" {
            let selected = select(&request[1]).map(|database| self.held.database = database);
            reply.extend(selected.err().unwrap_or("+OK\r\n").as_bytes());
            Some(())
        } else {
            crate::run(name, request, self.client, self.held, &mut reply)
        };
        if let Some(inner) = inner.filter(|_| answered.is_some()) {
            measures::show_line(self.client, self.held.database, "lua");
            inner.note_slot(reply.len(), self.in_one_slot);
            inner.note(name, request, self.client, reply.len());
        }
        if named.place.is_none() && reply.starts_with(WRONG_NUMBER_START) {
            return Err(WRONG_NUMBER.into());
        }
        answered.map(|()| reply).ok_or(LOCK_MISSED.into())
    }

    fn check_room(&self, name: &[u8], request: &[Key]) -> Result<(), &'static str> {
        let is_first = self.stage.load(Relaxed) == RUNS;
        let is_refused = self.is_full && is_first && commands::needs_room(name, request);
        let error = OUT_OF_MEMORY.trim_start_matches('-').trim_end();
        (!is_refused).then_some(()).ok_or(error)
    }

    fn check_write(&self, name: &[u8], request: &[Key]) -> Result<(), &'static str> {
        if self.reads_only {
            return Err(ONLY_READS);
        }
        if let Some(refusal) = replicas::find_refusal() {
            return Err(refusal.trim_start_matches('-').trim_end());
        }
        let limit = MEMORY_LIMIT.load(Relaxed);
        let added = ENTRY_MEMORY + request.iter().map(|part| part.len()).sum::<usize>();
        let removes = limit > 0 && takes_all(POLICY.load(Relaxed));
        let is_full = removes && counted() + added > limit + limit / 4;
        if is_full && !SHRINKING_COMMANDS.contains(&name) {
            return Err(OUT_OF_MEMORY.trim_start_matches('-').trim_end());
        }
        let before = self.stage.compare_exchange(RUNS, WROTE, Relaxed, Relaxed);
        (before != Err(KILLED)).then_some(()).ok_or(KILLED_REPLY)
    }

    fn take_turn(&mut self, is_needed: bool) -> Option<()> {
        if is_needed && self.held.turn.is_none() {
            let has_changed = self.stage.load(Relaxed) == WROTE;
            let tries = [SPINS, LATE_SPINS][usize::from(has_changed)];
            self.held.turn = (0..tries).find_map(|_| try_turn());
            self.held.missed = self.held.turn.is_none();
        }
        (!self.held.missed).then_some(())
    }

    fn is_declared(&self, number: usize) -> bool {
        self.declared.binary_search(&number).is_ok()
    }

    fn note_shards(&mut self, named: &Named, request: &[Key]) -> Option<()> {
        if named.has_one_key {
            let shard = find_shard(hash_key(&request[1]));
            let number = self.held.database * SHARDS + shard;
            self.strays |= !self.is_declared(number);
            self.take_turn(self.strays && !self.may_stray)?;
            return keys::lock_sorted([number].into_iter(), self.held);
        }
        let name = &*named.name;
        let databases = keys::find_databases(name, request, self.held.database);
        self.strays |= match commands::find_shards(name, request) {
            Some(Shards::Certain(shards)) => databases.iter().any(|database| {
                let mut numbers = shards.iter().map(|shard| database * SHARDS + shard);
                numbers.any(|number| !self.is_declared(number))
            }),
            shards => matches!(shards, Some(Shards::All)),
        };
        self.take_turn(self.strays && !self.may_stray)
    }
}

unsafe extern "C-unwind" fn push_lists(state: *mut lua_State) -> i32 {
    unsafe {
        let lists = *ffi::lua_touserdata(state, 1).cast::<[&[Key]; 2]>();
        for words in lists {
            ffi::lua_createtable(state, words.len() as _, 0);
            for (place, word) in words.iter().enumerate() {
                push_text(state, word);
                ffi::lua_rawseti(state, -2, place as i64 + 1);
            }
        }
    }
    2
}

unsafe extern "C-unwind" fn push_answer(state: *mut lua_State) -> i32 {
    unsafe {
        let mut reply = *ffi::lua_touserdata(state, 1).cast::<&[u8]>();
        push_reply(state, &mut reply);
    }
    1
}

unsafe extern "C-unwind" fn run_short(state: *mut lua_State) -> i32 {
    unsafe {
        let used = ffi::lua_gc(state, ffi::LUA_GCCOUNT, 0) as usize * 1024;
        let run = RUN.get().cast::<Run>().as_mut();
        let run = run.expect("a running script");
        run_arguments(state, run);
        let reply = run.short_answer().filter(|_| used < MEMORY / 16);
        let Some(mut reply) = reply else {
            ffi::lua_pushboolean(state, 0);
            return 1;
        };
        ffi::lua_pushboolean(state, 1);
        push_reply(state, &mut reply);
    }
    2
}

unsafe fn run_arguments(state: *mut lua_State, run: &mut Run) {
    let count = unsafe { ffi::lua_gettop(state) };
    let mut request = Vec::with_capacity(count as usize);
    for place in 1..=count {
        request.extend(unsafe { read_word(state, place) });
    }
    unsafe { ffi::lua_settop(state, 0) };
    if request.len() == count as usize {
        run.keep_answer(request);
    } else {
        run.answer = Ok(Err(BAD_WORDS.into()));
    }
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
    (*kind, text, read_number(text))
}

fn read_number(text: &[u8]) -> f64 {
    if text.len() <= EXACT_DIGITS && text.iter().all(u8::is_ascii_digit) {
        let digits = text.iter().map(|digit| i64::from(digit - b'0'));
        return digits.fold(0, |sum, digit| sum * 10 + digit) as f64;
    }
    let number = str::from_utf8(text).ok();
    let number = number.and_then(|text| text.parse().ok());
    number.unwrap_or_default()
}

fn take_text<'a>(rest: &mut &'a [u8], length: usize) -> &'a [u8] {
    let (text, after) = rest.split_at_checked(length).unwrap_or_default();
    *rest = after.get(2..).unwrap_or_default();
    text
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
            b'$' => push_text(state, take_text(rest, count as usize)),
            b'=' => push_verbatim(state, rest, count as usize),
            b'*' => push_list(state, rest, count as usize),
            b'#' => ffi::lua_pushboolean(state, i32::from(text == b"t")),
            b'(' => {
                push_text(state, text);
                wrap_last(state, c"big_number");
            }
            b'|' => {
                push_fields(state, rest, count as usize, true);
                ffi::lua_pop(state, 1);
                push_reply(state, rest);
            }
            b'%' | b'~' => {
                push_fields(state, rest, count as usize, kind == b'%');
                wrap_last(state, [c"set", c"map"][usize::from(kind == b'%')]);
            }
            _ => ffi::lua_pushnil(state),
        }
    }
}

unsafe fn push_verbatim(state: *mut lua_State, rest: &mut &[u8], length: usize) {
    let whole = take_text(rest, length);
    let (format, text) = whole.split_at_checked(4).unwrap_or_default();
    unsafe {
        push_text(state, text);
        wrap_last(state, c"string");
        push_text(state, &format[..format.len().min(3)]);
        ffi::lua_setfield(state, -2, c"format".as_ptr());
        wrap_last(state, c"verbatim_string");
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

fn show_number(number: f64) -> Key {
    if number.is_nan() {
        let shown: [&[u8]; 2] = [b"nan", b"-nan"];
        return shown[usize::from(number.is_sign_negative())].into();
    }
    with_text(number + 0.0, |text| text.as_bytes().into())
}

unsafe fn read_word(state: *mut lua_State, place: i32) -> Option<Key> {
    match unsafe { ffi::lua_type(state, place) } {
        ffi::LUA_TSTRING => Some(unsafe { read_raw_text(state, place) }.into()),
        ffi::LUA_TNUMBER => Some(show_number(unsafe { ffi::lua_tonumber(state, place) })),
        _ => None,
    }
}

fn join_lines(text: &[u8]) -> impl Iterator<Item = u8> {
    let bytes = text.iter();
    bytes.map(|byte| if b"\r\n".contains(byte) { b' ' } else { *byte })
}

fn to_whole(number: f64) -> i64 {
    let has_room = number < -(i64::MIN as f64);
    [i64::MIN, number as i64][usize::from(has_room)]
}

fn write_whole(number: i64, reply: &mut Vec<u8>) {
    reply.push(b':');
    reply.extend(number.to_string().as_bytes());
    reply.extend(b"\r\n");
}

fn boolean(value: bool, protocol: i64) -> &'static str {
    let forms = if protocol == 3 {
        ["#f\r\n", "#t\r\n"]
    } else {
        [":0\r\n", ":1\r\n"]
    };
    forms[usize::from(value)]
}

fn write_line(kind: u8, text: &[u8], reply: &mut Vec<u8>) {
    reply.push(kind);
    reply.extend(join_lines(text));
    reply.extend(b"\r\n");
}

fn write_value(
    value: &Value,
    answer: &Answer,
    depth: usize,
    reply: &mut Vec<u8>,
) -> mlua::Result<()> {
    match value {
        Value::String(text) => {
            bulk(&text.as_bytes(), reply);
        }
        Value::Integer(number) => write_whole(to_whole(*number as f64), reply),
        Value::Number(number) => write_whole(to_whole(*number), reply),
        Value::Boolean(value) if answer.shows_booleans => {
            reply.extend(boolean(*value, answer.protocol).as_bytes());
        }
        Value::Boolean(true) => reply.extend(b":1\r\n"),
        Value::Table(table) => {
            let is_small = depth > 0 && answer.tables.get() > 0;
            let error = mlua::Error::runtime(TOO_DEEP);
            is_small.then_some(()).ok_or(error)?;
            answer.tables.set(answer.tables.get() - 1);
            write_table(table, answer, depth - 1, reply)?
        }
        _ => missing(answer.protocol, reply),
    }
    Ok(())
}

fn write_table(
    table: &Table,
    answer: &Answer,
    depth: usize,
    reply: &mut Vec<u8>,
) -> mlua::Result<()> {
    let protocol = answer.protocol;
    let [error, status, double, map, set, big_number, verbatim] = answer.fields;
    for (name, kind) in [(error, b'-'), (status, b'+')] {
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
    if let Some(number) = script_libraries::number(&table.raw_get(double)?) {
        reply_score(Some(number), protocol, reply);
        return Ok(());
    }
    for (name, is_map) in [(map, true), (set, false)] {
        if let Value::Table(values) = table.raw_get(name)? {
            let (mut count, mut parts) = (0, Vec::new());
            for pair in values.pairs::<Value, Value>() {
                let (key, value) = pair?;
                write_value(&key, answer, depth, &mut parts)?;
                if is_map {
                    write_value(&value, answer, depth, &mut parts)?;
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
    if let Value::String(text) = table.raw_get(big_number)? {
        let text: Vec<_> = join_lines(&text.as_bytes()).collect();
        if protocol == 3 {
            write_line(b'(', &text, reply);
        } else {
            bulk(&text, reply);
        }
        return Ok(());
    }
    if let Value::Table(parts) = table.raw_get(verbatim)?
        && let Value::String(format) = parts.raw_get("format")?
        && let Value::String(text) = parts.raw_get("string")?
    {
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
        write_value(&value, answer, depth, &mut parts)?;
        count += 1;
    }
    write!(reply, "*{count}\r\n")?;
    reply.extend(parts);
    Ok(())
}
