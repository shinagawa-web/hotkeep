use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::fmt::Display;
use std::ops::{Range, RangeInclusive};
use std::sync::atomic::{AtomicI64, AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};
use std::{array, mem, thread};

use crate::calls;
use crate::clients::{self, Client};
use crate::commands::{self, Shards};
use crate::counts::add_to_command;
use crate::{
    Key, NAME_LIMIT, QUEUED, REPLIES_LIMIT, channels, limits, listening, parse_number, random,
    read_memory_limit, replicas, settings, slot_stats,
};

pub const MONITORED: u8 = 1;
pub const ALL_TIMED: u8 = 2;
pub const HOT_KEYS: u8 = 4;
pub const ASLEEP: u8 = 8;
pub const SLOTS_COUNTED: u8 = 16;
pub const UNTIMED: u8 = 32;

const SHOWN_ARGUMENTS: usize = 32;
const SHOWN_LENGTH: usize = 128;
const SHORT_TIME: i64 = 1000;
const SPIKES: usize = 160;
const HOT_LIMIT: usize = 10_000;
const BUCKETS: usize = 32;
const KNOWN_LIMIT: usize = 32;
const BUFFER: i64 = 8192;
const LENGTH_LINE: usize = 8;
const MISSING_LENGTH: usize = b"*-1\r\n".len();
const MULTI: &[u8] = b"*1\r\n$5\r\nMULTI\r\n";
const KEYS_REFUSED: &[u8] = b"-ERR Replica can't interact with the keyspace\r\n";

static FLAGS: AtomicU8 = AtomicU8::new(0);
static LARGE: AtomicI64 = AtomicI64::new(1 << 20);
static SLEEP: Mutex<()> = Mutex::new(());
static LOGS: Mutex<[Log; 3]> = Mutex::new(
    [const {
        Log {
            next: 0,
            entries: VecDeque::new(),
        }
    }; 3],
);
static TIMES: Mutex<BTreeMap<usize, Arc<Times>>> = Mutex::new(BTreeMap::new());
static HOT: Mutex<Hot> = Mutex::new(Hot {
    second: 0,
    counts: BTreeMap::new(),
    last: Vec::new(),
});
pub static SPIKED: Mutex<BTreeMap<&str, Spikes>> = Mutex::new(BTreeMap::new());

thread_local! {
    static KNOWN_TIMES: RefCell<BTreeMap<usize, Arc<Times>>> = const { RefCell::new(BTreeMap::new()) };
}

macro_rules! settings {
    ($($name:literal => $value:expr, $least:literal..=$most:expr;)*) => {
        pub static SETTINGS: [Setting; [$($name),*].len()] = [$(Setting {
            name: $name,
            value: AtomicI64::new($value),
            least: $least,
            most: $most,
        }),*];
    };
}

settings! {
    "commandlog-execution-slower-than" => 10_000, -1..=i64::MAX;
    "commandlog-request-larger-than" => 1 << 20, -1..=i64::MAX;
    "commandlog-reply-larger-than" => 1 << 20, -1..=i64::MAX;
    "commandlog-slow-execution-max-len" => 128, 0..=i64::MAX;
    "commandlog-large-request-max-len" => 128, 0..=i64::MAX;
    "commandlog-large-reply-max-len" => 128, 0..=i64::MAX;
    "latency-monitor-threshold" => 0, 0..=i64::MAX;
    "hotkeys-top-k" => 0, 0..=1000;
    "hotkeys-sampling-percentage" => 1, 1..=100;
    "busy-reply-threshold" => 5000, 0..=i64::MAX;
    "maxclients" => 10_000, 1..=0xffff_ffff;
    "maxclients-reserved" => 0, 0..=0xffff_ffff;
    "cluster-node-timeout" => 15_000, 0..=i64::MAX;
    "tracking-table-max-keys" => 1_000_000, 0..=i64::MAX;
    "acllog-max-len" => 128, 0..=i64::MAX;
    "repl-ping-replica-period" => 10, 1..=0x7fff_ffff;
    "repl-backlog-ttl" => 3600, 0..=i64::MAX;
    "repl-backlog-size" => 10 << 20, 1..=i64::MAX;
    "min-replicas-to-write" => 0, 0..=0x7fff_ffff;
    "min-replicas-max-lag" => 10, 0..=0x7fff_ffff;
    "cluster-slot-migration-log-max-len" => 1000, 0..=i64::MAX;
    "stream-node-max-entries" => 100, 0..=i64::MAX;
    "lfu-decay-time" => 1, 0..=0x7fff_ffff;
    "shutdown-timeout" => 10, 0..=0x7fff_ffff;
    "client-query-buffer-limit" => 1 << 30, 1_048_576..=i64::MAX;
    "maxmemory-clients" => 0, -100..=i64::MAX;
    "maxmemory-samples" => 5, 1..=64;
    "key-load-delay" => 0, -0x8000_0000..=0x7fff_ffff;
    "cluster-announce-port" => 0, 0..=65_535;
    "cluster-announce-bus-port" => 0, 0..=65_535;
    "timeout" => 0, 0..=0x7fff_ffff;
    "tcp-keepalive" => 300, 0..=0x7fff_ffff;
    "lfu-log-factor" => 10, 0..=0x7fff_ffff;
    "replica-priority" => 100, 0..=0x7fff_ffff;
    "replica-announce-port" => 0, 0..=65_535;
    "repl-timeout" => 60, 1..=0x7fff_ffff;
    "cluster-manual-failover-timeout" => 5000, 1..=0x7fff_ffff;
    "cluster-replica-validity-factor" => 10, 0..=0x7fff_ffff;
    "proto-max-bulk-len" => 512 << 20, 1_048_576..=i64::MAX;
    "cluster-announce-client-port" => 0, 0..=65_535;
    "cluster-replica-priority" => 0, 0..=0x7fff_ffff;
    "cluster-migration-barrier" => 1, 0..=0x7fff_ffff;
    "tcp-backlog" => 511, 0..=0x7fff_ffff;
    "hll-sparse-max-bytes" => 3000, 0..=i64::MAX;
    "max-new-connections-per-cycle" => 10, 1..=1000;
    "maxmemory-eviction-tenacity" => 10, 0..=100;
}
const LATENCY: usize = 6;
const TOP: usize = 7;
const PERCENTAGE: usize = 8;
pub const BUSY: usize = 9;
pub const MOST_CLIENTS: usize = 10;
pub const RESERVED: usize = 11;
pub const NODE_TIMEOUT: usize = 12;
pub const TRACKED_KEYS: usize = 13;
pub const LOG_LENGTH: usize = 14;
pub const PING_PERIOD: usize = 15;
pub const BACKLOG_TIME: usize = 16;
pub const BACKLOG_SIZE: usize = 17;
pub const FEWEST_REPLICAS: usize = 18;
pub const MOST_LAG: usize = 19;
pub const MOVES_KEPT: usize = 20;
pub const STREAM_ENTRIES: usize = 21;
pub const DECAY_TIME: usize = 22;
pub const ENDING_TIME: usize = 23;
pub const MOST_UNREAD: usize = 24;
pub const CLIENT_MEMORY: usize = 25;
pub const SAMPLES: usize = 26;
pub const LOAD_DELAY: usize = 27;
pub const ANNOUNCED_PORT: usize = 28;
pub const ANNOUNCED_BUS_PORT: usize = 29;
pub const IDLE_TIME: usize = 30;
pub const ALIVE_TIME: usize = 31;
pub const LOG_FACTOR: usize = 32;
pub const PRIORITY: usize = 33;
pub const REPLICA_PORT: usize = 34;
pub const LINK_TIME: usize = 35;
pub const BY_HAND_TIME: usize = 36;
pub const VALIDITY: usize = 37;
pub const LONGEST_TEXT: usize = 38;
pub const SEEN_PORT: usize = 39;
pub const REPLICA_ORDER: usize = 40;
pub const BARRIER: usize = 41;
pub const QUEUE: usize = 42;
pub const SPARSE_BYTES: usize = 43;
pub const NEW_CLIENTS: usize = 44;
pub const TENACITY: usize = 45;

type Name = ([u8; NAME_LIMIT], usize);
type Times = [AtomicU64; BUCKETS];
pub type Histogram = [u64; BUCKETS];
type HotKey = (usize, Key);

#[derive(Default)]
pub struct Spikes {
    pub places: VecDeque<(u64, u64)>,
    pub most: u64,
    pub sum: u64,
    pub count: u64,
}

pub struct Setting {
    pub name: &'static str,
    value: AtomicI64,
    least: i64,
    most: i64,
}

pub struct Entry {
    pub id: u64,
    pub time: u64,
    pub value: u64,
    pub arguments: Vec<Key>,
    pub address: String,
    pub client: Key,
}

pub struct Log {
    next: u64,
    pub entries: VecDeque<Entry>,
}

struct Hot {
    second: u64,
    counts: BTreeMap<HotKey, u64>,
    last: Vec<(u64, HotKey)>,
}

#[derive(Default)]
struct Kept {
    count: usize,
    words: Vec<(usize, usize)>,
    bytes: Vec<u8>,
}

struct Watched {
    name: Name,
    known: Option<usize>,
    size: usize,
    is_kept: bool,
    is_valid: bool,
    was_open: bool,
    place: Option<Place>,
}

#[derive(Clone, Copy)]
struct Place {
    slot: Option<usize>,
    length: usize,
    is_exec: bool,
}

pub struct Inner {
    started: Instant,
    size: usize,
    arguments: Option<Vec<Key>>,
    slot: Option<Option<usize>>,
}

struct Counted {
    word: Key,
    subcommand: Option<Key>,
    has_subcommands: bool,
    name: Name,
    times: Arc<Times>,
    count: u32,
    left_out: u32,
    turn: u32,
    shown: [u64; 4],
    command: usize,
    lengths: RangeInclusive<usize>,
    is_quick: bool,
    is_unchanged: bool,
}

#[derive(Default)]
pub struct Meter {
    started: Option<Instant>,
    limit: usize,
    last: u64,
    count: u32,
    turn: u32,
    place: usize,
    command: usize,
    is_long: bool,
    is_left_out: bool,
    is_known: bool,
    is_untimed: bool,
    known: Vec<Counted>,
    kept: Kept,
    watched: Option<Watched>,
    length: Option<usize>,
    before_wait: Option<Duration>,
}

pub fn find_setting(name: &str) -> Option<&'static Setting> {
    let name = settings::find_name(name);
    SETTINGS.iter().find(|setting| setting.name == name)
}

impl Setting {
    pub fn get(&self) -> i64 {
        self.value.load(Relaxed)
    }

    pub fn range(&self) -> [i64; 2] {
        [self.least, self.most]
    }

    pub fn read(&self, text: &[u8]) -> Result<i64, String> {
        if self.name == SETTINGS[CLIENT_MEMORY].name {
            return Ok(limits::read_client_memory(text)?);
        }
        let (least, most) = (self.least, self.most);
        let number = self.read_number(text)?;
        i64::try_from(number)
            .ok()
            .filter(|number| (least..=most).contains(number))
            .ok_or(format!(
                "argument must be between {least} and {most} inclusive"
            ))
    }

    fn read_number(&self, text: &[u8]) -> Result<i128, &'static str> {
        if [BACKLOG_SIZE, MOST_UNREAD, LONGEST_TEXT, SPARSE_BYTES]
            .map(|size| SETTINGS[size].name)
            .contains(&self.name)
        {
            let text = [text, b"0"][usize::from(text.is_empty())];
            let size = str::from_utf8(text).ok().and_then(read_memory_limit);
            return size
                .map(|size| size as i128)
                .ok_or("argument must be a memory value");
        }
        parse_number(text, i64::MIN..=i64::MAX)
            .map(i128::from)
            .ok_or("argument couldn't be parsed into an integer")
    }

    pub fn set(&self, value: i64) {
        self.value.store(value, Relaxed);
        let [slow, request, reply, ..] = &SETTINGS;
        let large = (request.get() as u64).min(reply.get() as u64);
        LARGE.store(large as i64, Relaxed);
        change_flag(ALL_TIMED, (0..SHORT_TIME).contains(&slow.get()));
        change_flag(HOT_KEYS, SETTINGS[TOP].get() > 0);
        if SETTINGS[TOP].get() == 0 {
            forget_hot_keys(&(0..usize::MAX));
        }
        shorten_logs();
        replicas::note_settings();
    }
}

pub fn hold<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn change_flag(flag: u8, is_on: bool) {
    if is_on {
        FLAGS.fetch_or(flag, Relaxed);
    } else {
        FLAGS.fetch_and(!flag, Relaxed);
    }
}

pub fn is_monitored() -> bool {
    FLAGS.load(Relaxed) & MONITORED != 0
}

pub fn is_timed() -> bool {
    FLAGS.load(Relaxed) & UNTIMED == 0
}

pub fn counts_slots() -> bool {
    FLAGS.load(Relaxed) & SLOTS_COUNTED != 0
}

pub fn sleep_for_all(time: Duration) {
    let held = hold(&SLEEP);
    change_flag(ASLEEP, true);
    thread::sleep(time);
    change_flag(ASLEEP, false);
    drop(held);
}

pub fn logs() -> MutexGuard<'static, [Log; 3]> {
    hold(&LOGS)
}

fn shorten_logs() {
    for (log, limit) in logs().iter_mut().zip(&SETTINGS[3..]) {
        log.entries.truncate(limit.get() as usize);
    }
}

pub fn time() -> Duration {
    SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default()
}

fn find_name(first: &[u8]) -> Name {
    let length = first.len().min(NAME_LIMIT);
    let mut name = [0; NAME_LIMIT];
    name[..length].copy_from_slice(&first[..length]);
    name.make_ascii_uppercase();
    (name, length)
}

fn count_hidden(name: &[u8], word: &[u8]) -> usize {
    match (name, &*word.to_ascii_uppercase()) {
        (b"CONFIG", b"REQUIREPASS" | b"MASTERAUTH" | b"PRIMARYAUTH")
        | (b"CONFIG", b"MASTERUSER" | b"PRIMARYUSER")
        | (b"MIGRATE", b"AUTH") => 1,
        (b"MIGRATE", b"AUTH2") | (b"HELLO", b"AUTH") => 2,
        _ => 0,
    }
}

fn hide_passwords(name: &[u8], mut request: Vec<Key>) -> Vec<Key> {
    if !matches!(name, b"ACL" | b"AUTH" | b"CONFIG" | b"HELLO" | b"MIGRATE") {
        return request;
    }
    let names_user = |word: &Key| {
        let names = [&b"DELUSER"[..], b"GETUSER", b"SETUSER"];
        names.contains(&&*word.to_ascii_uppercase())
    };
    if name == b"ACL" {
        let hidden = request.get(1).is_some_and(names_user);
        let words = request.iter_mut().skip(2).filter(|_| hidden);
        words.for_each(|word| *word = b"(redacted)".as_slice().into());
        return request;
    }
    let is_migrate = name == b"MIGRATE";
    let mut hidden = request.len() * usize::from(name == b"AUTH");
    let start = 1 + 5 * usize::from(is_migrate && request.len() > 5);
    for word in request.iter_mut().skip(start) {
        if hidden > 0 {
            *word = b"(redacted)".as_slice().into();
            hidden -= 1;
        } else if is_migrate && word.eq_ignore_ascii_case(b"KEYS") {
            break;
        } else {
            hidden = count_hidden(name, word);
        }
    }
    request
}

impl Kept {
    fn keep(&mut self, request: &[Key]) {
        self.count = request.len();
        self.words.clear();
        self.bytes.clear();
        for word in request.iter().take(SHOWN_ARGUMENTS) {
            let start = &word[..word.len().min(SHOWN_LENGTH)];
            self.bytes.extend_from_slice(start);
            self.words
                .push((self.bytes.len(), word.len() - start.len()));
        }
    }

    fn trim(&self, name: &[u8]) -> Vec<Key> {
        let is_long = self.count > SHOWN_ARGUMENTS;
        let count = SHOWN_ARGUMENTS - usize::from(is_long);
        let left = self.count.saturating_sub(count);
        let mut start = 0;
        let words = self.words.iter().take(count).map(|&(end, left)| {
            let word = &self.bytes[mem::replace(&mut start, end)..end];
            let end = [String::new(), format!("... ({left} more bytes)")];
            let end = &end[usize::from(left > 0)];
            [word, end.as_bytes()].concat().into()
        });
        let end = is_long.then_some(format!("... ({left} more arguments)"));
        hide_passwords(name, words.collect())
            .into_iter()
            .chain(end.map(|end| end.into_bytes().into()))
            .collect()
    }
}

fn trim(name: &[u8], request: &[Key]) -> Vec<Key> {
    let mut kept = Kept::default();
    kept.keep(request);
    kept.trim(name)
}

fn write_line(request: &[Key]) -> String {
    let words = request.iter().map(|word| {
        let parts = word.iter().map(|byte| match byte {
            7 => "\\a".to_string(),
            8 => "\\b".to_string(),
            b'\'' => "'".to_string(),
            byte => byte.escape_ascii().to_string(),
        });
        format!("\"{}\"", parts.collect::<String>())
    });
    words.collect::<Vec<_>>().join(" ")
}

fn prepare_line(name: &[u8], request: &[Key]) -> String {
    let is_left_out = matches!(
        name,
        b"ACL"
            | b"COMMANDLOG"
            | b"CONFIG"
            | b"DEBUG"
            | b"HOTKEYS"
            | b"LATENCY"
            | b"MODULE"
            | b"MONITOR"
            | b"SHUTDOWN"
            | b"SLOWLOG"
    );
    if is_left_out || !commands::is_valid(name, request) {
        return String::new();
    }
    write_line(&hide_passwords(name, request.to_vec()))
}

pub fn show_line(client: &mut Client, database: usize, address: impl Display) {
    let line = mem::take(&mut client.line);
    if !line.is_empty() {
        let time = time();
        let (seconds, micros) = (time.as_secs(), time.subsec_micros());
        let line = format!("+{seconds}.{micros:06} [{database} {address}] {line}\r\n");
        channels::tell_monitors(line.into_bytes());
    }
}

fn is_quick(name: &[u8]) -> bool {
    matches!(
        name,
        b"GET"
            | b"SET"
            | b"PING"
            | b"INCR"
            | b"DECR"
            | b"INCRBY"
            | b"EXISTS"
            | b"EXPIRE"
            | b"TTL"
            | b"SETEX"
            | b"HGET"
            | b"HSET"
            | b"HINCRBY"
            | b"LPUSH"
            | b"RPUSH"
            | b"LPOP"
            | b"RPOP"
            | b"SADD"
            | b"SREM"
            | b"SISMEMBER"
            | b"ZADD"
            | b"ZSCORE"
            | b"ZINCRBY"
            | b"HEXISTS"
            | b"HLEN"
            | b"LLEN"
            | b"PTTL"
            | b"SCARD"
            | b"STRLEN"
            | b"TYPE"
            | b"ZCARD"
            | b"ZRANK"
            | b"OBJECT"
    )
}

pub fn find_size(request: &[Key]) -> usize {
    request.iter().map(|word| word.len() + LENGTH_LINE).sum()
}

fn is_quick_inside(name: &[u8]) -> bool {
    matches!(
        name,
        b"DEL"
            | b"GETDEL"
            | b"HDEL"
            | b"HEXISTS"
            | b"HLEN"
            | b"HMGET"
            | b"LLEN"
            | b"MGET"
            | b"MSET"
            | b"PEXPIRE"
            | b"PEXPIREAT"
            | b"PTTL"
            | b"SCARD"
            | b"STRLEN"
            | b"UNLINK"
            | b"ZCARD"
            | b"ZREM"
    )
}

pub fn watch_inner(
    name: &[u8],
    request: &[Key],
    size: usize,
    client: &mut Client,
) -> Option<Inner> {
    let is_small = LARGE.load(Relaxed) as u64 >= size.max(BUFFER as usize) as u64;
    let flags = FLAGS.load(Relaxed);
    let is_plain = flags == 0 && is_small;
    if is_plain && (is_quick(name) || is_quick_inside(name)) {
        return None;
    }
    if is_monitored() {
        client.line = prepare_line(name, request);
    }
    Some(Inner {
        arguments: (!is_plain || commands::is_write(name)).then(|| trim(name, request)),
        size,
        slot: (flags & SLOTS_COUNTED != 0).then(|| slot_stats::find_used(name, request)),
        started: Instant::now(),
    })
}

fn count_hot_keys(request: &[Key], database: usize) {
    let mut hot = hold(&HOT);
    hot.turn();
    let is_chosen = random() % 100 < SETTINGS[PERCENTAGE].get() as usize;
    let keys = commands::list_keys(request).unwrap_or_default();
    let room = HOT_LIMIT.saturating_sub(hot.counts.len()) * usize::from(is_chosen);
    for key in keys.into_iter().take(room) {
        *hot.counts.entry((database, key.clone())).or_default() += 1;
    }
}

impl Hot {
    fn turn(&mut self) {
        let second = time().as_secs();
        if self.second != second {
            let counts = mem::take(&mut self.counts);
            let is_next = self.second + 1 == second;
            let counts = counts.into_iter().filter(|_| is_next);
            self.last = counts.map(|(key, count)| (count, key)).collect();
            self.last.sort_unstable();
            self.last.reverse();
            self.last.truncate(SETTINGS[TOP].get() as usize);
            self.second = second;
        }
    }
}

pub fn hot_keys() -> Vec<(HotKey, u64)> {
    let mut hot = hold(&HOT);
    hot.turn();
    let share = SETTINGS[PERCENTAGE].get() as u64;
    let keys = hot.last.iter();
    keys.map(|(count, key)| (key.clone(), count * 100 / share))
        .collect()
}

pub fn forget_hot_keys(databases: &Range<usize>) {
    let is_kept = |(database, _): &HotKey| !databases.contains(database);
    let mut hot = hold(&HOT);
    hot.counts.retain(|key, _| is_kept(key));
    hot.last.retain(|(_, key)| is_kept(key));
}

fn find_times(command: usize) -> Arc<Times> {
    hold(&TIMES).entry(command).or_default().clone()
}

fn find_own_times(command: usize) -> Arc<Times> {
    KNOWN_TIMES.with_borrow_mut(|known| {
        let times = known.entry(command).or_insert_with(|| find_times(command));
        times.clone()
    })
}

pub fn histogram(command: usize) -> Histogram {
    let times = find_times(command);
    array::from_fn(|bucket| times[bucket].load(Relaxed))
}

pub fn forget_times() {
    for count in hold(&TIMES).values().flat_map(|times| times.iter()) {
        count.store(0, Relaxed);
    }
}

fn shorten_word(word: &[u8]) -> u64 {
    match *word {
        [a, b, c] => u64::from_le_bytes([a, b, c, 0, 3, 0, 0, 0]),
        [a, b, c, d] => u64::from_le_bytes([a, b, c, d, 4, 0, 0, 0]),
        _ => 0,
    }
}

impl Inner {
    pub fn note_slot(&self, reply: usize, in_one_slot: bool) {
        if let Some(Some(slot)) = self.slot {
            slot_stats::add(slot_stats::SENT, slot, reply as u64);
        }
        let used = self.slot.map(|slot| slot.filter(|_| in_one_slot));
        slot_stats::choose(used);
    }

    pub fn note(self, name: &[u8], request: &[Key], client: &Client, reply: usize) {
        let spent = self.started.elapsed().as_micros() as u64;
        let values = [spent, self.size as u64, reply as u64];
        if is_over(values) {
            let arguments = self.arguments.unwrap_or_else(|| trim(name, request));
            log(client, name, values, &arguments);
        }
    }
}

impl Counted {
    fn is_same(&self, request: &[Key]) -> bool {
        self.word == request[0]
            && (!self.has_subcommands || self.subcommand.as_ref() == request.get(1))
    }
}

impl Meter {
    pub fn command(&self) -> usize {
        self.command
    }

    pub fn uncount(&self, is_quick: bool) {
        add_to_command(
            self.command,
            calls::DONE,
            u64::from(is_quick).wrapping_neg(),
        );
    }

    pub fn leave_out(&mut self, is_quick: bool) {
        if is_quick {
            self.known[self.place].left_out += 1;
        } else {
            self.is_left_out = true;
        }
    }

    pub fn pause(&mut self) {
        self.started = None;
    }

    pub fn expect_length(&mut self, (request, length): (Vec<Key>, Option<usize>)) -> Vec<Key> {
        self.length = length;
        request
    }

    pub fn expect_long(&mut self) {
        self.is_long = true;
        self.last = 0;
    }

    pub fn begin(&mut self, now: Instant, client: &Client) {
        self.started = Some(now);
        client.listed.note_use(now);
        let large = LARGE.load(Relaxed);
        let flags = FLAGS.load(Relaxed);
        self.is_untimed = flags & UNTIMED != 0;
        self.limit = match flags & !UNTIMED {
            0 if large as u64 >= BUFFER as u64 => (large as usize).min(REPLIES_LIMIT),
            _ => 0,
        };
        self.last *= u64::from(self.limit > 0);
    }

    #[inline(always)]
    pub fn is_quick(&mut self, request: &[Key], client: &Client) -> bool {
        let word = shorten_word(&request[0]);
        if word != 0 && word == self.last {
            self.count += 1;
            return true;
        }
        self.turn(request, client)
    }

    #[inline(never)]
    fn turn(&mut self, request: &[Key], client: &Client) -> bool {
        if self.started.is_none() {
            self.begin(Instant::now(), client);
        }
        self.add_counted();
        self.last = 0;
        self.is_known = self.find_known(request);
        let is_watched = mem::take(&mut self.is_long) || self.limit == 0 || !self.is_known;
        if is_watched || !self.known[self.place].is_quick {
            return false;
        }
        client.listed.note_command(self.known[self.place].shown);
        self.command = self.known[self.place].command;
        self.last = shorten_word(&request[0]);
        self.count = 1;
        true
    }

    fn find_known(&mut self, request: &[Key]) -> bool {
        let mut known = self.known.iter();
        if let Some(place) = known.position(|counted| counted.is_same(request)) {
            self.place = place;
            self.note_turn();
            return true;
        }
        self.add_known(request).is_some()
    }

    fn note_turn(&mut self) {
        self.turn = self.turn.wrapping_add(1);
        self.known[self.place].turn = self.turn;
    }

    fn find_room(&self) -> Option<usize> {
        if self.known.len() < KNOWN_LIMIT {
            return Some(self.known.len());
        }
        let known = self.known.iter().enumerate();
        let noted = known.filter(|(_, counted)| counted.count == 0);
        let oldest = noted.max_by_key(|(_, counted)| self.turn.wrapping_sub(counted.turn));
        oldest.map(|(place, _)| place)
    }

    fn keep_known(&mut self, place: usize, counted: Counted) {
        if let Some(known) = self.known.get_mut(place) {
            *known = counted;
        } else {
            self.known.reserve_exact(1);
            self.known.push(counted);
        }
        self.place = place;
        self.note_turn();
    }

    fn add_known(&mut self, request: &[Key]) -> Option<()> {
        let word = &request[0];
        let name = find_name(word);
        let upper = &name.0[..name.1];
        let (_, lengths, _) = commands::find(upper)?;
        let shown = commands::show_name(upper, request);
        if shown.is_empty() {
            return None;
        }
        let place = self.find_room()?;
        let has_subcommands = commands::has_subcommands(upper);
        let command = calls::find_place(upper, request);
        let counted = Counted {
            word: word.clone(),
            subcommand: request.get(1).filter(|_| has_subcommands).cloned(),
            has_subcommands,
            name,
            times: find_own_times(command),
            shown: clients::pack(&shown),
            command,
            lengths,
            is_quick: is_quick(upper),
            is_unchanged: is_quick_inside(upper) && !commands::is_write(upper),
            count: 0,
            left_out: 0,
            turn: 0,
        };
        self.keep_known(place, counted);
        Some(())
    }

    fn add_counted(&mut self) {
        if let Some(counted) = self.known.get_mut(self.place) {
            let count = mem::take(&mut self.count);
            counted.count += count;
            add_to_command(counted.command, calls::DONE, count.into());
        }
    }

    fn recognize(&mut self, request: &[Key], was_open: bool, client: &Client) -> Watched {
        let size = find_size(request);
        if self.is_known {
            let known = &self.known[self.place];
            client.listed.note_command(known.shown);
            self.command = known.command;
            return Watched {
                name: known.name,
                known: Some(self.place),
                size,
                is_kept: !known.is_unchanged,
                is_valid: known.lengths.contains(&request.len()),
                was_open,
                place: None,
            };
        }
        let found = find_name(&request[0]);
        let name = &found.0[..found.1];
        let shown = commands::show_name(name, request);
        client.listed.note_command(clients::pack(&shown));
        self.command = calls::find_place(name, request);
        Watched {
            name: found,
            known: None,
            size,
            is_kept: true,
            is_valid: commands::find(name).is_some_and(|found| found.1.contains(&request.len())),
            was_open,
            place: None,
        }
    }

    #[inline(never)]
    pub fn watch(
        &mut self,
        request: &[Key],
        was_open: bool,
        client: &mut Client,
        replies: &mut Vec<u8>,
    ) -> bool {
        let mut watched = self.recognize(request, was_open, client);
        let length = self.length.take();
        let name = &watched.name.0[..watched.name.1];
        if watched.is_kept {
            self.kept.keep(request);
        }
        if uses_times(name) {
            self.note_counted(client);
        }
        self.limit = 0;
        self.last = 0;
        let flags = FLAGS.load(Relaxed) & !UNTIMED;
        if flags != 0 {
            drop(hold(&SLEEP));
            let shards = commands::find_shards(name, request);
            if client.is_monitor && matches!(shards, Some(Shards::All | Shards::Certain(_))) {
                replies.extend(KEYS_REFUSED);
                client.is_refused = true;
                self.watched = Some(watched);
                return true;
            }
            if flags & SLOTS_COUNTED != 0 {
                slot_stats::choose(None);
                watched.place = Some(Place {
                    slot: slot_stats::find_used(name, request),
                    length: length.unwrap_or_else(|| slot_stats::find_length(request)),
                    is_exec: name == b"EXEC",
                });
            }
            if flags & MONITORED != 0 {
                client.line = prepare_line(name, request);
            }
            if flags & HOT_KEYS != 0 {
                count_hot_keys(request, client.database);
            }
        }
        self.watched = Some(watched);
        false
    }

    #[inline(always)]
    pub fn is_noted(&self, reply: usize) -> bool {
        reply >= self.limit
    }

    pub fn was_open(&self) -> bool {
        self.watched
            .as_ref()
            .is_some_and(|watched| watched.was_open)
    }

    pub fn end(&mut self, request: &[Key], client: &mut Client) {
        if self.count > 0 {
            self.note(request, client, 0, false);
        }
        self.started = None;
    }

    #[inline(never)]
    pub fn note(&mut self, request: &[Key], client: &mut Client, reply: usize, is_hidden: bool) {
        self.add_counted();
        if is_hidden {
            client.line.clear();
        }
        show_line(client, client.database, listening::Watched(client.address));
        if client.waiting.is_some() {
            self.before_wait = self.started.map(|started| started.elapsed());
            self.pause();
            return;
        }
        let is_queued = is_hidden && self.was_open();
        let watched = self.watched.take();
        let now = Instant::now();
        let spent = now - self.started.unwrap_or(now);
        self.begin(now, client);
        let place = watched.as_ref().and_then(|watched| watched.place);
        if let Some(place) = place {
            self.note_slot(
                place,
                spent,
                reply * usize::from(!client.is_silent()),
                is_queued,
            );
        }
        self.before_wait = None;
        self.note_times(watched.as_ref(), spent, client);
        note_spike("command", spent);
        let size = watched.as_ref().map_or(0, |watched| watched.size);
        let values = [spent.as_micros() as u64, size as u64, reply as u64];
        let is_shown = !is_queued && watched.as_ref().is_none_or(|watched| watched.is_valid);
        if is_shown && is_over(values) {
            if watched.as_ref().is_none_or(|watched| !watched.is_kept) {
                self.kept.keep(request);
            }
            let name = watched.map_or_else(|| self.known[self.place].name, |watched| watched.name);
            let name = &name.0[..name.1];
            log(client, name, values, &self.kept.trim(name));
        }
    }

    fn note_slot(&self, place: Place, spent: Duration, reply: usize, is_queued: bool) {
        let slot = slot_stats::take_chosen().unwrap_or(place.slot);
        let Some(slot) = slot else {
            return;
        };
        if is_queued {
            let received = place.length * usize::from(reply == QUEUED.len());
            slot_stats::add_request(slot, Duration::ZERO, received, 0);
        } else if let Some(before) = self.before_wait {
            let is_served = usize::from(reply > MISSING_LENGTH);
            let (received, sent) = (place.length * is_served, reply * is_served);
            slot_stats::add_request(slot, before + spent, received, sent);
        } else if !self.is_left_out {
            let received = place.length + MULTI.len() * usize::from(place.is_exec);
            slot_stats::add_request(slot, spent, received, reply);
        }
    }

    fn note_counted(&mut self, client: &Client) {
        let now = Instant::now();
        let spent = now - self.started.replace(now).unwrap_or(now);
        self.note_times(None, spent, client);
    }

    fn note_times(&mut self, watched: Option<&Watched>, spent: Duration, client: &Client) {
        let quick = self.known.iter().map(|counted| counted.count).sum::<u32>();
        let count = quick + u32::from(watched.is_some());
        let each = split_time(spent.as_nanos() as u64, count.into());
        let bucket = find_bucket(each);
        let timed = u64::from(!self.is_untimed);
        for counted in self.known.iter_mut().filter(|counted| counted.count > 0) {
            let count = mem::take(&mut counted.count) - mem::take(&mut counted.left_out);
            client.listed.add_calls(count as usize);
            counted.times[bucket].fetch_add(u64::from(count) * timed, Relaxed);
            calls::add_time(counted.command, each, count.into());
        }
        if let Some(Watched { name, known, .. }) = watched
            && !mem::take(&mut self.is_left_out)
        {
            client.listed.add_calls(1);
            if let Some(place) = *known {
                self.known[place].times[bucket].fetch_add(timed, Relaxed);
            } else if commands::find(&name.0[..name.1]).is_some() {
                find_times(self.command)[bucket].fetch_add(timed, Relaxed);
            } else {
                return;
            }
            calls::add_time(self.command, each, 1);
        }
    }
}

pub fn uses_times(name: &[u8]) -> bool {
    matches!(name, b"CLIENT" | b"CONFIG" | b"INFO" | b"LATENCY")
}

fn split_time(nanos: u64, count: u64) -> u64 {
    if count > 1 { nanos / count } else { nanos }
}

fn find_bucket(nanos: u64) -> usize {
    let micros = nanos / 1000;
    (64 - micros.leading_zeros() as usize).min(BUCKETS - 1)
}

pub fn share_time(started: Instant, called: &[(usize, u64)]) {
    let spent = started.elapsed().as_nanos() as u64;
    let each = split_time(spent, called.iter().map(|(_, count)| count).sum());
    let bucket = find_bucket(each);
    let timed = u64::from(is_timed());
    KNOWN_TIMES.with_borrow_mut(|known| {
        for &(command, count) in called {
            let times = known.entry(command).or_insert_with(|| find_times(command));
            times[bucket].fetch_add(count * timed, Relaxed);
            calls::add_time(command, each, count);
        }
    });
}

fn is_over(values: [u64; 3]) -> bool {
    let mut limits = values.iter().zip(&SETTINGS);
    limits.any(|(value, setting)| *value >= setting.get() as u64)
}

fn log(client: &Client, name: &[u8], values: [u64; 3], arguments: &[Key]) {
    let mut logs = logs();
    for ((log, value), setting) in logs.iter_mut().zip(values).zip(&SETTINGS) {
        if value >= setting.get() as u64 && commands::find(name).is_some() {
            log.entries.push_front(Entry {
                id: log.next,
                time: time().as_secs(),
                value,
                arguments: arguments.to_vec(),
                address: listening::show_client(client.address),
                client: client.name(),
            });
            log.next += 1;
        }
    }
    drop(logs);
    shorten_logs();
}
pub fn time_event<T>(event: &'static str, action: impl FnOnce() -> T) -> T {
    if SETTINGS[LATENCY].get() == 0 {
        return action();
    }
    let start = Instant::now();
    let result = action();
    note_spike(event, start.elapsed());
    result
}

#[inline(always)]
pub fn note_spike(event: &'static str, spent: Duration) {
    let limit = SETTINGS[LATENCY].get() as u64;
    if limit > 0 {
        note_long(event, spent.as_millis() as u64, limit);
    }
}

fn note_long(event: &'static str, millis: u64, limit: u64) {
    if millis >= limit {
        let mut spiked = hold(&SPIKED);
        let spikes = spiked.entry(event).or_default();
        spikes.most = spikes.most.max(millis);
        spikes.sum += millis;
        spikes.count += 1;
        let second = time().as_secs();
        match spikes.places.back_mut() {
            Some((last, high)) if *last == second => *high = millis.max(*high),
            _ => spikes.places.push_back((second, millis)),
        }
        let extra = spikes.places.len().saturating_sub(SPIKES);
        spikes.places.drain(..extra);
    }
}
