use std::cell::RefCell;
use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::error::Error;
use std::ffi::OsString;
use std::fmt::NumBuffer;
use std::future::{pending, poll_fn};
use std::hash::{BuildHasher, Hasher};
use std::hint::{black_box, spin_loop};
use std::io::{self, ErrorKind, Write};
use std::ops::{Deref, DerefMut, Index, Range, RangeInclusive};
use std::pin::pin;
use std::sync::atomic::{
    AtomicBool, AtomicI64, AtomicU8, AtomicU32, AtomicU64, AtomicUsize,
    Ordering::{Relaxed, Release, SeqCst},
};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, TryLockError};
use std::task::Poll;
use std::time::{Duration, Instant, SystemTime};
use std::{env, iter, mem, slice, thread};

use tikv_jemallocator::Jemalloc;
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, Take, copy, sink,
};
use tokio::net::TcpStream;
use tokio::runtime::{Builder, Handle, RuntimeFlavor};
use tokio::task::{block_in_place, yield_now};
use tokio::time::{sleep, timeout};

use blocking::{ROLE_CHANGED, Waiter};
use clients::{BLOCKED, Client, EXEMPT, MONITOR, READING, ROOM};
use commands::Kind::{
    Blocking, Hashes, Lists, Nearby, Operating, Places, Scripts, Server, Sets, SortedSets, Streams,
    Strings,
};
use commands::Shards;
use conditions::Condition;
use config_file::Line;
use counts::{COMMANDS, CONNECTIONS, EVICTED, EXPIRED, FREED_LARGE, SENT};
use due_blocks::DueBlocks;
use encodings::{LONGEST, MOST_FIELDS, MOST_MEMBERS};
use ends::{Due, End, change_due, move_due};
use field_expiry::ExpiringHash;
use item::{Item, View};
use large_list::LargeList;
use listening::{Address, Door, UnixSocket};
use measures::{Meter, NEW_CLIENTS, TENACITY, hold};
use numbers::{Entry, MOST, Numbers};
use packed::{Packed, Spot};
use path_hashes::PathHash;
use reader::Reader;
use repeated::Repeated;
use replicas::Changes;
use slot_stats::Counted;
use slots::{SLOTS, find_slot};
use sorted_set::SortedSet;
use stream::Stream;
use unused::Candidate;
use valkey_texts::Texts;
use valkey_words::Deleted;
use watch::{Mark, Watching};
use whole::{Whole, read_whole};
use writer::Writer;

mod acl;
mod backlog;
mod bit_fields;
mod bit_operations;
mod bits;
mod blocking;
mod calls;
mod channels;
mod clients;
mod cluster;
mod cluster_state;
mod commands;
mod conditions;
mod config_file;
mod copies;
mod counts;
mod descriptions;
mod digests;
mod documents;
mod due_blocks;
mod encodings;
mod ending;
mod ends;
mod events;
mod failover;
mod field_expiry;
mod fields_with_options;
mod forwarding;
mod functions;
mod geo;
mod geo_search;
mod hashes;
mod held;
mod help;
mod hyperloglog;
mod importing;
mod info;
mod item;
mod keys;
mod large_list;
mod large_whole;
mod latency_graph;
mod lcs;
mod left_out;
mod limits;
mod listening;
mod lists;
mod log_file;
mod long_float;
mod lua_patterns;
mod lzf;
mod measures;
mod memory_reports;
mod migrate;
mod numbers;
mod operating;
mod order;
mod packed;
mod parts;
mod path_hashes;
mod pause;
mod pid_file;
mod places;
mod reader;
mod refusals;
mod renamed;
mod repeated;
mod replicas;
mod rights;
mod room;
mod run;
mod saving;
mod scan;
mod script_keys;
mod script_libraries;
mod script_words;
mod scripts;
mod server;
mod sets;
mod settings;
mod sha256;
mod shared_hyperloglog;
mod slot_commands;
mod slot_moves;
mod slot_stats;
mod slots;
mod sort;
mod sorted_set;
mod sorted_set_algebra;
mod source;
mod stream;
mod stream_groups;
mod streams;
mod strings;
mod strings_with_options;
mod summaries;
mod tracking;
mod unused;
mod user_file;
mod users;
mod uses;
mod valkey_copy;
mod valkey_feed;
mod valkey_file;
mod valkey_format;
mod valkey_link;
mod valkey_old;
mod valkey_small;
mod valkey_streams;
mod valkey_texts;
mod valkey_words;
mod valkey_writer;
mod values;
mod watch;
mod whole;
mod writer;
mod zone;

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
type Key = Box<[u8]>;
type Filled = [AtomicU64; SHARDS / 64];
type Outcome<T> = std::result::Result<T, &'static str>;

const EARLY: &[&str] = &["dir", log_file::SETTING, log_file::LEVEL];
const ARGUMENTS: &str = "the arguments";
const USAGE: &str = "usage: hotkeep [<file of settings>] --port <port> [--bind <address> ...] \
    [--protected-mode yes|no] \
    [--cluster-enabled yes|no] [--cluster-port <port>] [--cluster-config-file <name>] \
    [--cluster-node-timeout <milliseconds>] [--cluster-require-full-coverage yes|no] \
    [--cluster-announce-hostname <name>] [--cluster-announce-human-nodename <name>] \
    [--cluster-announce-ip <address>] [--cluster-announce-port <number>] \
    [--cluster-announce-bus-port <number>] [--cluster-announce-client-port <number>] \
    [--cluster-announce-client-ipv4 <address>] [--cluster-announce-client-ipv6 <address>] \
    [--cluster-replica-priority <number>] [--cluster-migration-barrier <number>] \
    [--cluster-replica-no-failover yes|no] \
    [--cluster-preferred-endpoint-type ip|hostname|unknown-endpoint] \
    [--cluster-forward-requests yes|no] \
    [--cluster-allow-pubsubshard-when-down yes|no] \
    [--cluster-allow-reads-when-down yes|no] \
    [--cluster-manual-failover-timeout <milliseconds>] \
    [--cluster-replica-validity-factor <number>] \
    [--cluster-allow-replica-migration yes|no] [--cluster-slot-stats-enabled yes|no] \
    [--enable-debug-command yes|no] \
    [--replicaof <host> <port>] [--masteruser <name>] [--masterauth <password>] \
    [--aclfile <name>] [--acl-pubsub-default allchannels|resetchannels] \
    [--user <name> <rule> ...] [--role <name> <rule> ...] \
    [--rename-command <name> <new name>] \
    [--repl-ping-replica-period <seconds>] [--repl-backlog-ttl <seconds>] \
    [--repl-backlog-size <bytes>] [--repl-timeout <seconds>] \
    [--min-replicas-to-write <number>] [--min-replicas-max-lag <seconds>] \
    [--replica-serve-stale-data yes|no] [--replica-priority <number>] \
    [--lfu-decay-time <minutes>] [--lfu-log-factor <number>] \
    [--latency-tracking yes|no] [--latency-tracking-info-percentiles <number> ...] \
    [--replica-announce-ip <host>] \
    [--replica-announce-port <number>] \
    [--replica-announced yes|no] \
    [--replica-read-only yes|no] \
    [--replica-ignore-maxmemory yes|no] \
    [--shutdown-timeout <seconds>] [--stop-writes-on-bgsave-error yes|no] \
    [--client-query-buffer-limit <bytes>] [--hll-sparse-max-bytes <bytes>] \
    [--maxmemory-clients <bytes>|<percent>%] \
    [--maxmemory-policy allkeys-lru|allkeys-lfu|allkeys-random|volatile-lru|volatile-lfu|\
    volatile-random|volatile-ttl|noeviction] [--notify-keyspace-events <letters>]";
const REDIS_VERSION: &str = "7.2.4";
const VALKEY_VERSION: &str = "9.2.2";
const REQUEST_LIMIT: u64 = 1024 * 1024 * 1024;
const ARGUMENT_MEMORY: u64 = 56;
const COUNT_LIMIT_BEFORE_LOGIN: i64 = 10;
const LENGTH_LIMIT_BEFORE_LOGIN: i64 = 16384;
const PIECE: usize = 65536;
const LIST_PIECE: usize = 4096;
const NAME_LIMIT: usize = 21;
const QUEUED: &[u8] = b"+QUEUED\r\n";
const KEPT_ARGUMENTS: usize = 16;
const LEAST_PART: usize = b"$0\r\n\r\n".len();
const LINE_LIMIT: u64 = 65536;
const COUNT_LIMIT: i64 = 2147483647;
const FEWEST_WITH_ROOM: usize = 1024;
const ERROR_LIMIT: usize = 128;
const REPLIES_LIMIT: usize = 65536;
const BULK_EXTRA: usize = 32;
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);
const SPINS: usize = 200;
const LOCK_STARTS: usize = 8;
const NOT_AWAITED: usize = usize::MAX;
const FREED_AT_ONCE: usize = 4096;
const LOCK_PAUSE: Duration = Duration::from_micros(20);
const STACK: usize = 8 * 1024 * 1024;
const CLOSE_LIMIT: Duration = Duration::from_secs(1);

const NEVER: i64 = i64::MIN;
const KEPT_BLOCK: usize = 64;
const READ_TOGETHER: usize = 1024;
const FETCH_TOGETHER: usize = 16;
const FETCH_AHEAD: usize = 8;
const FETCH_LEAST: usize = 32 * 1024;
const REMOVED_TOGETHER: usize = 16;
const EVEN_TENACITY: i64 = 10;
const MOST_TENACITY: i64 = 100;
const REMOVED_IN_TURN: usize = 4;
const REMOVE_ROUNDS: usize = 16;
const CLOCK_START: u32 = 1 << 31;
const REMOVE_PAUSE: Duration = Duration::from_millis(100);

const LOOKS: usize = 16;
const ENTRY_MEMORY: usize = 61;
const EXPIRY_MEMORY: usize = 29;
const FIELD_EXPIRY_MEMORY: usize = 29;
const GROUP_MEMORY: usize = 32;
const HASH_MEMORY: usize = 64;
const LIST_MEMORY: usize = 48;
const SET_MEMORY: usize = 64;
const _: () = assert!(size_of::<Group>() <= GROUP_MEMORY);

const PASSWORD_NEEDED: &str =
    "set the environment variable PASSWORD to listen on an address that is not loopback";

const WRONG_TYPE: &str = "-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const NOT_A_NUMBER: &str = "-ERR value is not an integer or out of range\r\n";
const NOT_A_COUNT: &str = "-ERR value is out of range, must be positive\r\n";
const NO_DATABASE: &str = "-ERR DB index is out of range\r\n";
const SYNTAX_ERROR: &str = "-ERR syntax error\r\n";
const NO_LOGIN: &str = "-NOAUTH Authentication required.\r\n";
const HELLO_NO_LOGIN: &str = "-NOAUTH HELLO must be called with the client already authenticated, \
    otherwise the HELLO <proto> AUTH <user> <pass> option can be used to authenticate the client \
    and select the RESP protocol version at the same time\r\n";
const EXEC_NO_LOGIN: &str =
    "-EXECABORT Transaction discarded because of: NOAUTH Authentication required.\r\n";
const WRONG_LOGIN: &str = "-WRONGPASS invalid username-password pair or user is disabled.\r\n";
const NO_PASSWORD: &str = "-ERR AUTH <password> called without any password configured for the \
    default user. Are you sure your configuration is correct?\r\n";

const OUT_OF_MEMORY: &str = "-OOM command not allowed when used memory > 'maxmemory'.\r\n";
const DISCARDED: &str = "-EXECABORT Transaction discarded because of previous errors.\r\n";
const EXEC_OUT_OF_MEMORY: &str = "-EXECABORT Transaction discarded because of: \
    OOM command not allowed when used memory > 'maxmemory'.\r\n";
const POLICY_NAMES: [&str; 8] = [
    "allkeys-lru",
    "noeviction",
    "volatile-lru",
    "volatile-ttl",
    "allkeys-lfu",
    "allkeys-random",
    "volatile-lfu",
    "volatile-random",
];
const ALL_KEYS: u8 = 0;
const KEEPS_DATA: u8 = 1;
const SOONEST: u8 = 3;
const LEAST_USED: u8 = 4;
const ANY: u8 = 5;
const LEAST_USED_ENDING: u8 = 6;
const ANY_ENDING: u8 = 7;
const UNKNOWN_POLICY: &str = "argument(s) must be one of the following: volatile-lru, \
    volatile-lfu, volatile-random, volatile-ttl, allkeys-lru, allkeys-lfu, allkeys-random, \
    noeviction";

const SHARDS: usize = SLOTS;
const GROUP: usize = 64;
const BESIDE: usize = 16;
const DATABASES: usize = 2 * BESIDE;
const FREE: u32 = u32::MAX;
const NO_INDEX_LIMIT: usize = 16;
const SHORT_POSITION: u32 = (1 << 13) - 1;
const SHORT_TEXTS: usize = 25;
const TOUCHED_TOGETHER: usize = 16;

#[global_allocator]
static ALLOCATOR: Jemalloc = Jemalloc;

static DATA: [OnceLock<Box<[Shard]>>; DATABASES] = [const { OnceLock::new() }; DATABASES];
static TURN: Mutex<()> = Mutex::new(());
static FILLED: [Filled; DATABASES] =
    [const { [const { AtomicU64::new(0) }; SHARDS / 64] }; DATABASES];
static ENDING: [Filled; DATABASES] =
    [const { [const { AtomicU64::new(0) }; SHARDS / 64] }; DATABASES];
static ENDING_SHARDS: Apart = Apart(AtomicUsize::new(0));
static DUE: [[AtomicI64; SHARDS]; DATABASES] =
    [const { [const { AtomicI64::new(0) }; SHARDS] }; DATABASES];
static GROUPS_DUE: [[AtomicI64; SHARDS / GROUP]; DATABASES] =
    [const { [const { AtomicI64::new(0) }; SHARDS / GROUP] }; DATABASES];
static REMOVES_MORE: AtomicBool = AtomicBool::new(false);
static DUE_TURNS: AtomicUsize = AtomicUsize::new(0);
static HASHER: LazyLock<RandomState> = LazyLock::new(RandomState::new);
static MEMORY_LIMIT: AtomicUsize = AtomicUsize::new(0);
static POLICY: AtomicU8 = AtomicU8::new(ALL_KEYS);
static PASSWORD: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static STORED: Apart = Apart(AtomicUsize::new(0));
static TEXTS: AtomicUsize = AtomicUsize::new(0);
static CHANGES: [AtomicU64; SHARDS] = [const { AtomicU64::new(0) }; SHARDS];
static MOVES: [AtomicU64; SHARDS] = [const { AtomicU64::new(0) }; SHARDS];
static CLOCK: AtomicU32 = AtomicU32::new(CLOCK_START);

#[repr(align(128))]
struct Apart(AtomicUsize);

#[repr(align(128))]
struct Shard(Mutex<Table>);

trait Row {
    fn key(&self) -> &[u8];
    fn hash(&self) -> u32;
}

type FoundPlaces = [Option<usize>; TOUCHED_TOGETHER];

struct Rows<T> {
    items: Vec<T>,
    index: Vec<u32>,
}

#[derive(Default)]
#[repr(C)]
struct Table {
    number: usize,
    rows: Rows<Item>,
    counted: usize,
    is_uncopied: bool,
    past: RefCell<BTreeSet<u32>>,
    dirty: BTreeSet<Key>,
    deleted: BTreeSet<Key>,
    ended: Vec<(Key, Vec<Key>)>,
    expiries: DueBlocks,
    field_expiries: BTreeSet<Due>,
    watched: BTreeMap<Key, Vec<Mark>>,
    waiting: BTreeMap<Key, Vec<Arc<Waiter>>>,
    replaced: Vec<Item>,
    leaving: BTreeSet<Key>,
}

struct Locked(MutexGuard<'static, Table>);

impl Locked {
    fn new(mut table: MutexGuard<'static, Table>) -> Locked {
        if mem::take(&mut table.is_uncopied) {
            saving::copy_table(&table);
        }
        Locked(table)
    }
}

enum Access<'a> {
    Taken(Locked),
    Held(&'a mut Table),
}

#[derive(Default)]
struct Locks {
    database: usize,
    in_multi: bool,
    in_script: bool,
    missed: bool,
    kept_count: Option<isize>,
    delay: Option<u64>,
    idle: Option<Vec<(Key, u32)>>,
    is_noted_later: bool,
    turn: Option<MutexGuard<'static, ()>>,
    tables: held::Tables,
    changes: Changes,
}

struct Name([u8; NAME_LIMIT], usize);

struct Transaction {
    database: usize,
    requests: VecDeque<(Name, Vec<Key>)>,
    shards: Vec<usize>,
    databases: Vec<(usize, bool)>,
    whole: usize,
    may_stray: bool,
    is_asking: bool,
    memory_left: u64,
    failed: bool,
}

#[derive(Clone)]
enum Hash {
    Small(Packed),
    Large(Box<LargeHash>),
    Expiring(Box<ExpiringHash>),
}

#[derive(Clone, Default)]
struct LargeHash {
    fields: Rows<Field>,
    memory: usize,
    was_large: bool,
}

#[derive(Clone)]
enum List {
    Small(Packed),
    Whole(Numbers),
    Large(Box<LargeList>),
}

#[derive(Clone)]
enum Field {
    Short {
        hash: u32,
        name_length: u8,
        length: u8,
        texts: [u8; SHORT_TEXTS],
    },
    Long {
        hash: u32,
        name_length: u32,
        texts: Box<[u8]>,
    },
}

#[derive(Clone)]
struct Member {
    name: Key,
    hash: u32,
}

#[derive(Clone)]
enum Set {
    Small(Packed),
    Whole(Whole),
    Large(Box<LargeSet>),
}

#[derive(Clone, Default)]
struct LargeSet {
    members: Rows<Member>,
    memory: usize,
    was_large: bool,
}

#[derive(Clone)]
enum Group {
    Hash(Hash),
    List(List),
    Set(Set),
    SortedSet(SortedSet),
    Paths(Box<PathHash>),
    Stream(Box<Stream>),
}

#[derive(Clone)]
enum Value {
    Text(Box<[u8]>),
    Group(Box<Group>),
}

#[derive(Default)]
struct SetOptions<'a> {
    expiry: Option<i64>,
    keeps_expiry: bool,
    condition: Option<bool>,
    compared: Option<(&'a Key, bool)>,
    reply: SetReply,
}

#[derive(Default, PartialEq)]
enum SetReply {
    #[default]
    Status,
    Number,
    Before,
}

impl Shard {
    fn lock(&'static self) -> Option<Locked> {
        self.0.lock().ok().map(Locked::new)
    }

    fn try_lock(&'static self) -> Option<Locked> {
        self.0.try_lock().ok().map(Locked::new)
    }

    fn wait(&'static self) -> Option<Locked> {
        wait_for(&self.0, false)?.map(Locked::new)
    }

    fn remove_ended(&'static self, held: &mut Duration) -> bool {
        let removed = self.lock().map(|mut table| {
            let start = Instant::now();
            let now = operating::removal_time();
            let replaced = mem::take(&mut table.replaced);
            let mut items = table.remove_expired(now);
            let mut fields = table.remove_expired_fields(now);
            if !operating::FREES_LATER.load(Relaxed) {
                items.clear();
                fields.clear();
            }
            let first = table.first_due();
            table.due().store(first, Relaxed);
            table.group_due().fetch_min(first, Release);
            if table.is_unused() {
                room::note_unused(table.number);
            }
            *held += start.elapsed();
            (first <= now, items, fields, replaced)
        });
        removed.is_some_and(|(has_more, ..)| has_more)
    }
}

impl Deref for Locked {
    type Target = Table;

    fn deref(&self) -> &Table {
        &self.0
    }
}

impl DerefMut for Locked {
    fn deref_mut(&mut self) -> &mut Table {
        &mut self.0
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        if !self.past.get_mut().is_empty() {
            self.remove_past();
        }
        room::count_keys(self.number / SHARDS, self.count_new());
        if !self.dirty.is_empty() || !self.ended.is_empty() {
            let mut changes = Changes::default();
            changes.is_apart = backlog::is_on() && self.has_only_removed();
            changes.collect(self);
            changes.send();
        }
    }
}

impl Deref for Access<'_> {
    type Target = Table;

    fn deref(&self) -> &Table {
        match self {
            Access::Taken(table) => table,
            Access::Held(table) => table,
        }
    }
}

impl DerefMut for Access<'_> {
    fn deref_mut(&mut self) -> &mut Table {
        match self {
            Access::Taken(table) => table,
            Access::Held(table) => table,
        }
    }
}

impl Locks {
    fn new(database: usize) -> Locks {
        let mut held = Locks::default();
        held.database = database;
        held
    }

    fn is_free(&self) -> bool {
        !self.in_multi && !self.in_script && self.tables.is_empty()
    }

    fn let_go(&mut self) {
        if !self.in_multi && !self.is_noted_later {
            self.finish();
        }
    }

    fn collect(&mut self) {
        for table in self.tables.values_mut() {
            self.changes.collect(table);
        }
    }

    fn count_new(&mut self) {
        let (mut database, mut added) = (0, 0);
        for table in self.tables.values_mut() {
            if table.number / SHARDS != database {
                room::count_keys(database, mem::take(&mut added));
                database = table.number / SHARDS;
            }
            added += table.count_new();
        }
        room::count_keys(database, added);
    }

    fn finish(&mut self) {
        if self.tables.is_empty() && self.changes.is_empty() {
            return;
        }
        if replicas::are_all_of_valkey() {
            self.tables.values_mut().for_each(Table::remove_past);
        }
        self.collect();
        self.changes.send();
        self.count_new();
        self.tables.clear();
    }

    fn note(&mut self, words: &[&[u8]]) {
        if replicas::are_there() && !copies::is_beside(self.database) {
            self.collect();
            self.changes.select(self.database);
            self.changes.add(words);
        }
    }
}

impl Locks {
    fn touch_shard(&self, hash: u64) {
        let shard = find_table(self.database * SHARDS + find_shard(hash));
        black_box(shard.map(|shard| shard.0.is_poisoned()));
    }

    fn try_shard(&mut self, hash: u64) -> Option<&Table> {
        let number = self.database * SHARDS + find_shard(hash);
        if let Err(place) = self.tables.find(number) {
            let table = find_table(number)?.try_lock()?;
            self.tables.insert(place, number, table);
        }
        self.tables.get(number)
    }

    fn fetch(&self, hashes: &[u64]) -> [Option<&Item>; FETCH_TOGETHER] {
        let mut tables = [None; FETCH_TOGETHER];
        let mut items = [None; FETCH_TOGETHER];
        if !has_many(self.database) {
            return items;
        }
        for (table, hash) in tables.iter_mut().zip(hashes) {
            *table = self.tables.get(self.database * SHARDS + find_shard(*hash));
            table.inspect(|table| table.rows.touch_slot(*hash as u32));
        }
        for ((item, table), hash) in items.iter_mut().zip(tables).zip(hashes) {
            *item = table.and_then(|table| table.rows.guess(*hash as u32));
            item.inspect(|item| item.touch());
        }
        items.iter().flatten().for_each(|item| item.touch_key());
        items
    }

    fn fetch_last(&self, hashes: &[u64]) {
        if !has_many(self.database) {
            return;
        }
        let step = usize::from(cluster::is_on());
        let numbers = hashes
            .iter()
            .map(|hash| self.database * SHARDS + find_shard(*hash));
        let tables = numbers.enumerate().map(|(count, number)| {
            let rows = &self.tables.get(number)?.rows;
            let place = rows.items.len().checked_sub(1 + count * step)?;
            Some((rows, &rows.items[place]))
        });
        let mut last = [None; FETCH_TOGETHER];
        for ((place, found), hash) in last.iter_mut().zip(tables).zip(hashes) {
            *place = found.inspect(|(rows, item)| {
                rows.touch_after(*hash as u32);
                item.touch();
            });
        }
        for (rows, item) in last.iter().flatten() {
            rows.touch_slot(item.hash);
        }
    }
}

impl Drop for Locks {
    fn drop(&mut self) {
        self.finish();
    }
}

impl Index<&usize> for Locks {
    type Output = Table;

    fn index(&self, shard: &usize) -> &Table {
        let number = self.database * SHARDS + shard;
        self.tables.get(number).expect("a held shard")
    }
}

fn find_whole(name: &[u8], request: &[Key]) -> usize {
    DATABASES * usize::from(operating::takes_all(name, request))
}

impl Name {
    fn new(name: &[u8]) -> Name {
        let (name, length) = read_name(name);
        Name(name, length)
    }
}

impl Deref for Name {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0[..self.1]
    }
}

impl Transaction {
    fn new(database: usize) -> Transaction {
        Transaction {
            database,
            requests: VecDeque::new(),
            shards: Vec::new(),
            databases: Vec::new(),
            whole: 0,
            may_stray: false,
            is_asking: false,
            memory_left: REQUEST_LIMIT,
            failed: false,
        }
    }

    fn add(&mut self, name: &[u8], request: &mut Vec<Key>, shards: Shards) -> Option<()> {
        let databases = keys::find_databases(name, request, self.database);
        let is_script = commands::is_script(name);
        self.whole = self.whole.max(find_whole(name, request));
        self.may_stray |= is_script && !scripts::keeps_to_keys(name, request);
        let shards = if is_script {
            commands::find_valid_keys(name, request).map_or(Shards::Nowhere, Shards::of)
        } else {
            shards
        };
        if matches!(shards, Shards::All) {
            let takes_all = name != b"DBSIZE";
            let noted = databases.iter().map(|database| (*database, takes_all));
            self.databases.extend(noted);
        }
        let shards = shards.certain();
        for database in &databases {
            let numbers = shards.iter().map(|shard| database * SHARDS + shard);
            self.hold_shards(numbers);
        }
        if name == b"SELECT" {
            self.database = *databases.last()?;
        }
        request.shrink_to_fit();
        self.queue(name, mem::take(request))
    }

    fn hold_shards(&mut self, numbers: impl Iterator<Item = usize>) {
        for number in numbers {
            if let Err(place) = self.shards.binary_search(&number) {
                self.shards.insert(place, number);
            }
        }
    }

    fn changes_data(&self) -> bool {
        let mut requests = self.requests.iter();
        requests.any(|(name, words)| {
            commands::is_valid_write(name, words) || scripts::is_write(name, words)
        })
    }

    fn reads_data(&self) -> bool {
        let mut requests = self.requests.iter();
        requests.any(|(name, words)| commands::is_valid_read(name, words))
    }

    fn only_names_channels(&self) -> bool {
        let mut requests = self.requests.iter();
        requests.all(|(name, words)| {
            let keys = commands::find_valid_keys(name, words);
            commands::names_channels(name) || keys.is_none_or(|mut keys| keys.next().is_none())
        })
    }

    fn may_change(&self) -> bool {
        let mut requests = self.requests.iter();
        requests.any(|(name, words)| {
            commands::changes_keys(name, words) || scripts::may_change(name, words)
        })
    }

    fn is_refused(&self) -> bool {
        let mut requests = self.requests.iter();
        requests.any(|(name, request)| is_refused(name, request))
    }

    fn memory(&self) -> u64 {
        REQUEST_LIMIT - self.memory_left
    }

    fn queue(&mut self, name: &[u8], request: Vec<Key>) -> Option<()> {
        let memory = request
            .iter()
            .map(|part| part.len() as u64 + ARGUMENT_MEMORY)
            .sum::<u64>();
        self.memory_left = self.memory_left.checked_sub(memory + ARGUMENT_MEMORY)?;
        self.requests.push_back((Name::new(name), request));
        Some(())
    }

    fn check(
        &self,
        conditions: &[Condition],
        client: &Client,
        held: &mut Locks,
    ) -> Option<[Option<String>; 2]> {
        if !cluster::is_on() {
            return Some([None, None]);
        }
        let requests = self.requests.iter();
        let used = requests.filter_map(|(name, words)| commands::find_valid_keys(name, words));
        let compared: Vec<_> = conditions.iter().map(|condition| condition.key).collect();
        let is_for_shard = compared.is_empty() && self.only_names_channels();
        let name: &[u8] = if is_for_shard { b"SPUBLISH" } else { b"EXEC" };
        let used: Vec<_> = compared.iter().copied().chain(used.flatten()).collect();
        let mut requests = self.requests.iter();
        let has_channels = requests.any(|(name, _)| commands::is_for_channels(name));
        let mut check = |keys: &[&Key], ignores_missing| {
            let checked = cluster::check_keys(
                name,
                keys,
                [self.is_asking, ignores_missing],
                client,
                self.changes_data(),
                held,
            );
            Some(checked?.err())
        };
        Some([check(&compared, false)?, check(&used, has_channels)?])
    }

    fn lock(&self, held: &mut Locks) -> Option<()> {
        if self.may_stray {
            held.turn = Some(wait_for(&TURN, false)??);
        }
        keys::lock_everything(self.whole, held)?;
        let counted = self.find_counted();
        if self.databases.is_empty() || counted.is_some() {
            keys::lock_sorted(self.shards.iter().copied(), held)?;
        }
        let is_counted = counted.is_some_and(|database| keys::keep_count(database, held));
        if self.databases.is_empty() || is_counted {
            return Some(());
        }
        keys::lock_until_held(|_| self.list_shards(), held)
    }

    fn find_counted(&self) -> Option<usize> {
        let (database, _) = *self.databases.first()?;
        let mut databases = self.databases.iter();
        let is_alone = databases.all(|counted| *counted == (database, false));
        let has_scripts = || {
            let mut requests = self.requests.iter();
            requests.any(|(name, _)| commands::is_script(name))
        };
        (is_alone && !self.may_change() && !has_scripts()).then_some(database)
    }

    fn list_shards(&self) -> Vec<usize> {
        let mut databases = self.databases.clone();
        databases.sort_unstable();
        databases.dedup();
        let used = databases.into_iter().flat_map(|(database, takes_all)| {
            keys::list_numbers(database, takes_all || self.may_stray)
        });
        let mut numbers: Vec<_> = self.shards.iter().copied().chain(used).collect();
        numbers.sort();
        numbers.dedup();
        numbers
    }

    async fn run(
        mut self,
        conditions: &[Key],
        watching: &mut Watching,
        client: &mut Client,
        replies: &mut Vec<u8>,
    ) -> Option<()> {
        let read = conditions::read(conditions);
        let conditions = read.as_deref().unwrap_or_default();
        let keys = conditions.iter().map(|condition| condition.key);
        self.hold_shards(keys.map(|key| client.database * SHARDS + find_shard(hash_key(key))));
        self.hold_shards(watching.shards().into_iter());
        let mut is_held = false;
        let may_change = self.may_change();
        client.has_asked = self.is_asking;
        let (errors, mut held) = loop {
            if is_held {
                sleep(cluster::HOLD_PAUSE).await;
            }
            cluster::wait_to_write(b"EXEC", may_change).await;
            let mut held = Locks::new(client.database);
            held.in_multi = true;
            self.lock(&mut held)?;
            let errors = self.check(conditions, client, &mut held)?;
            let mut found = errors.iter().flatten();
            let is_late = cluster::is_holding(b"EXEC") & may_change;
            let mut requests = self.requests.iter();
            is_held = requests.any(|(name, words)| migrate::holds(name, words, &held));
            if !is_late && !is_held && found.all(|error| error != cluster::HELD_BACK) {
                break (errors, held);
            }
        };
        let is_changed = watching.end(&mut held)?;
        client.listed.note_open(Some(self.requests.len()), 0);
        let [compared, used] = errors;
        let full = self.is_refused().then(|| EXEC_OUT_OF_MEMORY.into());
        let refusal = replicas::find_refusal().filter(|_| self.changes_data());
        let mut requests = self.requests.iter();
        let stale = requests.find_map(|(name, words)| replicas::find_stale_refusal(name, words));
        let refusal = refusal.or(stale);
        let refusal = refusal.map(|error| {
            let reason = error.trim_start_matches('-');
            format!("-EXECABORT Transaction discarded because of: {reason}")
        });
        let redirect = find_redirect(client, || self.changes_data(), || self.reads_data());
        client.is_refused =
            !is_changed && (full.is_some() || refusal.is_some() || redirect.is_some());
        let refused = if is_changed {
            compared
        } else {
            used.or(redirect).or(refusal).or(full)
        };
        let error = match (refused, read) {
            (Some(error), _) => Some(error),
            _ if is_changed => None,
            (_, Err(error)) => Some(error.into()),
            (_, Ok(conditions)) => match conditions::are_met(&conditions, &mut held)? {
                Ok(true) => return self.start(held, client, replies),
                Ok(false) => None,
                Err(error) => Some(error.into()),
            },
        };
        let stopped = blocking::nothing(client.protocol);
        replies.extend(error.as_deref().unwrap_or(stopped).as_bytes());
        Some(())
    }

    fn start(self, held: Locks, client: &mut Client, replies: &mut Vec<u8>) -> Option<()> {
        write_integer(b'*', self.requests.len() as i64, replies);
        self.go_on(held, client, replies)
    }

    async fn resume(self, client: &mut Client, replies: &mut Vec<u8>) -> Option<()> {
        let held = migrate::until_free(|| self.lock_again(client.database)).await;
        self.go_on(held, client, replies)
    }

    fn lock_again(&self, database: usize) -> Option<Locks> {
        let mut held = Locks::new(database);
        held.in_multi = true;
        self.lock(&mut held)?;
        let mut requests = self.requests.iter();
        let is_held = requests.any(|(name, words)| migrate::holds(name, words, &held));
        (!is_held).then_some(held)
    }

    fn go_on(mut self, mut held: Locks, client: &mut Client, replies: &mut Vec<u8>) -> Option<()> {
        let line = mem::take(&mut client.line);
        let mut started = Instant::now();
        let mut called = Vec::with_capacity(self.requests.len());
        let mut counted = Counted::read(&self.requests);
        let begin = replies.len();
        while let Some((name, mut request)) = self.requests.pop_front() {
            if measures::uses_times(&name) {
                measures::share_time(started, &mem::take(&mut called));
                started = Instant::now();
            }
            let size = measures::find_size(&request);
            let inner = measures::watch_inner(&name, &request, size, client);
            let before = replies.len();
            let command = calls::find_place(&name, &request);
            match rights::refuse_queued(client, &request, held.database) {
                Some(error) => replies.extend(error.as_bytes()),
                None => run(&name, &mut request, client, &mut held, replies)?,
            }
            calls::note(command, &request, &replies[before..], client);
            if replicas::is_applying() {
                replicas::note_reply(&name, &replies[before..])?;
            }
            called.push((command, 1));
            client.listed.add_calls(1);
            if let Some(inner) = inner {
                let address = listening::Watched(client.address);
                measures::show_line(client, client.database, address);
                inner.note(&name, &request, client, replies.len() - before);
                counted.note(replies.len() - begin);
            }
            if client.migration.is_some() {
                self.shards = held.tables.numbers().collect();
                client.stopped = Some(Box::new(self));
                break;
            }
        }
        client.line = line;
        measures::share_time(started, &called);
        counted.end();
        Some(())
    }
}

impl Default for Hash {
    fn default() -> Self {
        Hash::Small(Packed::default())
    }
}

impl Hash {
    fn len(&self) -> usize {
        match self {
            Hash::Small(packed) => packed.len() / 2,
            Hash::Large(large) => large.fields.items.len(),
            Hash::Expiring(expiring) => expiring.fields.len(),
        }
    }

    fn memory(&self) -> usize {
        match self {
            Hash::Small(packed) => packed.memory(),
            Hash::Large(large) => HASH_MEMORY + large.fields.room() + large.memory,
            Hash::Expiring(expiring) => expiring.memory(),
        }
    }

    fn find(&self, field: &[u8]) -> Option<usize> {
        match self {
            Hash::Small(packed) => Some(packed.find::<2>(field)? / 2),
            Hash::Large(large) => large.fields.find(hash_member(field), field),
            Hash::Expiring(expiring) => expiring.fields.find(field),
        }
    }

    fn find_values(&self, names: &[Key], now: i64) -> [Option<&[u8]>; TOUCHED_TOGETHER] {
        if let Hash::Small(packed) = self
            && !packed.is_timed()
        {
            let mut values = [None; TOUCHED_TOGETHER];
            packed.find_values(names, &mut values);
            return values;
        }
        let mut places = [None; TOUCHED_TOGETHER];
        match self.plain() {
            Hash::Large(large) => large.find_together(names, &mut places),
            _ => {
                for (place, name) in places.iter_mut().zip(names) {
                    *place = self.find(name);
                }
            }
        }
        places.map(|place| self.value_at(place?, now))
    }

    fn value(&self, position: usize) -> &[u8] {
        match self {
            Hash::Small(packed) => packed.entry(position * 2 + 1),
            Hash::Large(large) => large.fields.items[position].pair().1,
            Hash::Expiring(expiring) => expiring.fields.value(position),
        }
    }

    fn value_at(&self, position: usize, now: i64) -> Option<&[u8]> {
        let is_past = field_expiry::is_past(self.expiry(position), now);
        (!is_past).then(|| self.value(position))
    }

    fn get(&self, field: &[u8]) -> Option<&[u8]> {
        self.get_at(field, self.reading_time())
    }

    fn get_at(&self, field: &[u8], now: i64) -> Option<&[u8]> {
        let position = self.find_unexpired(field, now)?;
        Some(self.value(position))
    }

    fn visit(&self, now: i64, mut show: impl FnMut(&[u8], &[u8]) -> Option<()>) -> Option<()> {
        match self {
            Hash::Small(packed) if packed.is_timed() => {
                let mut entries = packed.entries(0);
                for time in packed.times() {
                    let (field, value) = (entries.next()?, entries.next()?);
                    if !field_expiry::is_past(time, now) {
                        show(field, value)?;
                    }
                }
            }
            Hash::Small(packed) => {
                let mut entries = packed.entries(0);
                while let Some(field) = entries.next() {
                    show(field, entries.next()?)?;
                }
            }
            Hash::Large(large) => {
                for field in &large.fields.items {
                    let (name, value) = field.pair();
                    show(name, value)?;
                }
            }
            Hash::Expiring(expiring) => return expiring.visit(now, &mut show),
        }
        Some(())
    }

    fn with_room(count: usize) -> Self {
        if count < FEWEST_WITH_ROOM {
            return Hash::default();
        }
        Hash::Large(Box::new(LargeHash {
            fields: Rows::with_room(count),
            ..LargeHash::default()
        }))
    }

    fn reserve(&mut self, added: &[Key]) {
        if let Hash::Small(packed) = self {
            packed.reserve(added);
        }
    }

    fn enlarge(&mut self) {
        let mut large = LargeHash::default();
        self.visit(NEVER, |field, value| {
            large.insert(field, value);
            Some(())
        });
        *self = Hash::Large(Box::new(large));
    }

    fn insert(&mut self, pair: &mut [Key; 2]) -> (usize, Option<Key>) {
        match self {
            Hash::Small(packed) if !packed.has_room_for_pair(pair) => {
                if packed.is_timed() {
                    let times = packed.times().collect();
                    self.enlarge();
                    self.keep_times(times);
                } else if !packed.widen_for(pair) {
                    self.enlarge();
                }
            }
            _ => {}
        }
        match self {
            Hash::Small(packed) => {
                let Some(place) = packed.find::<2>(&pair[0]) else {
                    let count = packed.len();
                    packed.insert(count, pair);
                    return (count / 2, None);
                };
                packed.put(place + 1, &pair[1]);
                (place / 2, Some(Key::default()))
            }
            Hash::Large(large) => large.insert(&pair[0], &pair[1]),
            Hash::Expiring(expiring) => expiring.insert(pair),
        }
    }

    fn remove(&mut self, field: &[u8], now: i64) -> Option<Key> {
        let position = self.find_unexpired(field, now)?;
        Some(self.remove_at(position))
    }

    fn remove_at(&mut self, position: usize) -> Key {
        let removed = match self {
            Hash::Small(packed) => {
                packed.remove_pair(position);
                Key::default()
            }
            Hash::Large(large) => large.remove_at(position),
            Hash::Expiring(expiring) => expiring.remove_at(position),
        };
        self.leave_times();
        removed
    }
}

impl Field {
    fn new(hash: u32, name: &[u8], value: &[u8]) -> Field {
        let length = name.len() + value.len();
        if length > SHORT_TEXTS {
            return Field::Long {
                hash,
                name_length: name.len() as u32,
                texts: [name, value].concat().into(),
            };
        }
        let mut texts = [0; SHORT_TEXTS];
        texts[..name.len()].copy_from_slice(name);
        texts[name.len()..length].copy_from_slice(value);
        Field::Short {
            hash,
            name_length: name.len() as u8,
            length: length as u8,
            texts,
        }
    }

    fn pair(&self) -> (&[u8], &[u8]) {
        match self {
            Field::Short {
                name_length,
                length,
                texts,
                ..
            } => texts[..usize::from(*length)].split_at(usize::from(*name_length)),
            Field::Long {
                name_length, texts, ..
            } => texts.split_at(*name_length as usize),
        }
    }

    fn value_mut(&mut self) -> &mut [u8] {
        match self {
            Field::Short {
                name_length,
                length,
                texts,
                ..
            } => &mut texts[usize::from(*name_length)..usize::from(*length)],
            Field::Long {
                name_length, texts, ..
            } => &mut texts[*name_length as usize..],
        }
    }

    fn memory(&self) -> usize {
        match self {
            Field::Short { .. } => 0,
            Field::Long { texts, .. } => allocated(texts.len()),
        }
    }

    fn into_texts(self) -> Key {
        match self {
            Field::Short { .. } => Key::default(),
            Field::Long { texts, .. } => texts,
        }
    }
}

impl LargeHash {
    fn find_together(&self, names: &[Key], places: &mut FoundPlaces) {
        let mut hashes = [0; TOUCHED_TOGETHER];
        for (hash, name) in hashes.iter_mut().zip(names) {
            *hash = hash_member(name);
            self.fields.touch_slot(*hash);
        }
        let hashes = &hashes[..names.len()];
        for (place, hash) in places.iter_mut().zip(hashes) {
            *place = self.fields.guess_place(*hash);
            black_box(place.map(|place| self.fields.items[place].hash()));
        }
        for place in places.iter().flatten() {
            black_box(self.fields.items[*place].pair().0.first().copied());
        }
        for ((place, hash), name) in places.iter_mut().zip(hashes).zip(names) {
            let guessed = place.filter(|place| self.fields.is_at(*place, *hash, name));
            *place = guessed.or_else(|| self.fields.find(*hash, name));
        }
    }

    fn insert(&mut self, name: &[u8], value: &[u8]) -> (usize, Option<Key>) {
        let hash = hash_member(name);
        if let Some(position) = self.fields.find(hash, name) {
            let field = &mut self.fields.items[position];
            let before = field.value_mut();
            if before.len() == value.len() {
                before.copy_from_slice(value);
                return (position, Some(Key::default()));
            }
            self.was_large |= value.len() > LONGEST;
            let replaced = mem::replace(field, Field::new(hash, name, value));
            self.memory += field.memory();
            self.memory -= replaced.memory();
            return (position, Some(replaced.into_texts()));
        }
        let field = Field::new(hash, name, value);
        self.memory += field.memory();
        self.fields.push(field);
        let count = self.fields.items.len();
        self.was_large |= count > MOST_FIELDS || name.len().max(value.len()) > LONGEST;
        (count - 1, None)
    }

    fn remove_at(&mut self, position: usize) -> Key {
        let field = self.fields.remove_at(position);
        self.fields.shrink();
        self.memory -= field.memory();
        field.into_texts()
    }
}

impl Default for List {
    fn default() -> Self {
        List::Small(Packed::default())
    }
}

impl List {
    fn len(&self) -> usize {
        match self {
            List::Small(packed) => packed.len(),
            List::Whole(numbers) => numbers.len(),
            List::Large(large) => large.len(),
        }
    }

    fn memory(&self) -> usize {
        match self {
            List::Small(packed) => packed.memory(),
            List::Whole(numbers) => numbers.memory(),
            List::Large(large) => large.memory(),
        }
    }

    fn get(&self, position: usize) -> Option<Entry<'_>> {
        if position >= self.len() {
            return None;
        }
        match self {
            List::Small(packed) => Some(Entry::Text(packed.entry(position))),
            List::Whole(numbers) => Some(Entry::Number(numbers.number(position).into())),
            List::Large(large) => large.get(position),
        }
    }

    fn values(&self) -> Box<dyn Iterator<Item = Entry<'_>> + '_> {
        match self {
            List::Small(packed) => Box::new(packed.entries(0).map(Entry::Text)),
            List::Whole(numbers) => Box::new(numbers.digits(0..numbers.len()).map(Entry::Number)),
            List::Large(large) => Box::new(large.values(0..large.len())),
        }
    }

    fn write(&self, range: Range<usize>, replies: &mut Vec<u8>) -> Option<()> {
        let count = range.len();
        match self {
            List::Small(packed) => {
                let entries = packed.entries(range.start);
                bulks('*', count, entries.take(count), replies)
            }
            List::Whole(numbers) => {
                write_integer(b'*', count as i64, replies);
                numbers.write(range, replies);
                Some(())
            }
            List::Large(large) => {
                write_integer(b'*', count as i64, replies);
                large.write(range, replies)
            }
        }
    }

    fn put_numbers(&mut self, range: Range<usize>, added: &[impl AsRef<[u8]>]) -> bool {
        if self.len() == 0
            && let Some(numbers) = Numbers::read(added, MOST)
        {
            *self = List::Whole(numbers);
            return true;
        }
        let List::Whole(numbers) = self else {
            return false;
        };
        let count = numbers.len() - range.len() + added.len();
        let is_put = numbers.replace(range, added, MOST);
        if !is_put && count <= MOST {
            *self = List::Small((&*numbers).into());
        }
        is_put
    }

    fn push(&mut self, values: &mut [Key], in_front: bool) {
        if let List::Large(large) = self {
            return large.push(values, in_front);
        }
        if in_front {
            values.reverse();
        }
        let end = if in_front { 0 } else { self.len() };
        if self.put_numbers(end..end, values) {
            return;
        }
        if let List::Small(packed) = self
            && packed.has_room(values)
        {
            return packed.insert(end, values);
        }
        if in_front {
            values.reverse();
        }
        self.enlarge();
        if let List::Large(large) = self {
            large.push(values, in_front);
        }
    }

    fn from_values(values: &[&[u8]]) -> Self {
        if let Some(numbers) = Numbers::read(values, MOST) {
            return List::Whole(numbers);
        }
        let mut packed = Packed::default();
        if !packed.has_room(values) {
            return List::Large(Box::new(values.into()));
        }
        packed.insert(0, values);
        List::Small(packed)
    }

    fn enlarge(&mut self) {
        let large = match self {
            List::Small(packed) => mem::take(packed).into(),
            List::Whole(numbers) => mem::take(numbers).into(),
            List::Large(_) => return,
        };
        *self = List::Large(Box::new(large));
    }

    fn pop(&mut self, in_front: bool, replies: &mut Vec<u8>) -> Option<()> {
        let end = |count: usize| if in_front { 0 } else { count - 1 };
        match self {
            List::Small(packed) => {
                let position = end(packed.len());
                bulk(packed.entry(position), replies)?;
                packed.remove(position, 1);
                Some(())
            }
            List::Whole(numbers) => {
                let position = end(numbers.len());
                numbers.write(position..position + 1, replies);
                numbers.remove(position..position + 1);
                Some(())
            }
            List::Large(large) => large.pop(in_front, replies),
        }
    }

    fn take(&mut self, range: Range<usize>) -> Vec<Key> {
        match self {
            List::Small(packed) => {
                let count = range.len();
                let entries = packed.entries(range.start).take(count);
                let taken = entries.map(Key::from).collect();
                packed.remove(range.start, count);
                taken
            }
            List::Whole(numbers) => {
                let digits = numbers.digits(range.clone());
                let taken = digits.map(|digits| Key::from(&*digits)).collect();
                numbers.remove(range);
                taken
            }
            List::Large(large) => large.take(range),
        }
    }
}

impl Default for Set {
    fn default() -> Self {
        Set::Small(Packed::default())
    }
}

impl Set {
    fn len(&self) -> usize {
        match self {
            Set::Small(packed) => packed.len(),
            Set::Whole(whole) => whole.len(),
            Set::Large(large) => large.members.items.len(),
        }
    }

    fn memory(&self) -> usize {
        match self {
            Set::Small(packed) => packed.memory(),
            Set::Whole(whole) => whole.memory(),
            Set::Large(large) => SET_MEMORY + large.members.room() + large.memory,
        }
    }

    fn contains(&self, name: &[u8]) -> bool {
        match self {
            Set::Small(packed) => packed.find::<1>(name).is_some(),
            Set::Whole(whole) => read_whole(name).is_some_and(|number| whole.find(number).is_ok()),
            Set::Large(large) => large.find(name).is_some(),
        }
    }

    fn write(&self, kind: char, replies: &mut Vec<u8>) -> Option<()> {
        match self {
            Set::Small(packed) => bulks(kind, packed.len(), packed.entries(0), replies),
            Set::Whole(whole) => whole.write(kind, replies),
            Set::Large(large) => {
                let names = large.members.items.iter().map(|member| &member.name);
                bulks(kind, names.len(), names, replies)
            }
        }
    }

    fn begin(&mut self, added: &[Key]) -> usize {
        let Set::Small(packed) = self else {
            return 0;
        };
        if packed.len() > 0 {
            return 0;
        }
        let Some((whole, taken)) = Whole::read(added) else {
            packed.reserve(added);
            return 0;
        };
        *self = Set::Whole(whole);
        taken
    }

    fn with_room(count: usize) -> Self {
        if count < FEWEST_WITH_ROOM {
            return Set::default();
        }
        Set::Large(Box::new(LargeSet {
            members: Rows::with_room(count),
            ..LargeSet::default()
        }))
    }

    fn with_texts(whole: &Whole) -> Self {
        if whole.was_large() {
            let mut large = LargeSet::default();
            for name in whole.all() {
                large.add(&mut name[..].into());
            }
            return Set::Large(Box::new(large));
        }
        let mut packed = Packed::default();
        packed.insert(0, &whole.all().collect::<Vec<_>>());
        Set::Small(packed)
    }

    fn add(&mut self, name: &mut Key) -> bool {
        if self.begin(slice::from_ref(name)) > 0 {
            return true;
        }
        match self {
            Set::Whole(whole) => {
                if let Some(is_new) = whole.add(name) {
                    return is_new;
                }
                *self = Set::with_texts(whole);
                self.add(name)
            }
            Set::Small(packed) => {
                let is_new = packed.find::<1>(name).is_none();
                let added = slice::from_ref(name);
                if is_new && packed.has_room(added) {
                    packed.insert(packed.len(), added);
                } else if is_new {
                    if let Some(whole) = Whole::read_large(packed.entries(0)) {
                        *self = Set::Whole(whole);
                        return self.add(name);
                    }
                    let mut large = LargeSet::default();
                    for name in packed.entries(0) {
                        large.add(&mut name.into());
                    }
                    large.add(name);
                    *self = Set::Large(Box::new(large));
                }
                is_new
            }
            Set::Large(large) => large.add(name),
        }
    }

    fn remove(&mut self, name: &[u8]) -> Option<Key> {
        match self {
            Set::Small(packed) => {
                packed.remove(packed.find::<1>(name)?, 1);
                Some(Key::default())
            }
            Set::Whole(whole) => {
                whole.remove(whole.find(read_whole(name)?).ok()?);
                Some(Key::default())
            }
            Set::Large(large) => Some(large.remove_at(large.find(name)?)),
        }
    }

    fn remove_at(&mut self, position: usize) -> Key {
        match self {
            Set::Small(packed) => {
                let name = packed.entry(position).into();
                packed.remove(position, 1);
                name
            }
            Set::Whole(whole) => whole.remove(position)[..].into(),
            Set::Large(large) => large.remove_at(position),
        }
    }

    fn pop(&mut self, count: usize) -> Vec<Key> {
        let length = self.len();
        let left = length - count.min(length);
        let lengths = (left + 1..=length).rev();
        lengths
            .map(|length| self.remove_at(random() % length))
            .collect()
    }
}

impl LargeSet {
    fn find(&self, name: &[u8]) -> Option<usize> {
        self.members.find(hash_member(name), name)
    }

    fn add(&mut self, name: &mut Key) -> bool {
        let hash = hash_member(name);
        let is_new = self.members.find(hash, name).is_none();
        if is_new {
            self.memory += allocated(name.len());
            let name = mem::take(name);
            self.was_large |= name.len() > LONGEST;
            self.members.push(Member { name, hash });
            self.was_large |= self.members.items.len() > MOST_MEMBERS;
        }
        is_new
    }

    fn remove_at(&mut self, position: usize) -> Key {
        let member = self.members.remove_at(position);
        self.members.shrink();
        self.memory -= allocated(member.name.len());
        member.name
    }
}

impl Group {
    fn memory(&self) -> usize {
        GROUP_MEMORY
            + match self {
                Group::Hash(hash) => hash.memory(),
                Group::List(list) => list.memory(),
                Group::Set(set) => set.memory(),
                Group::SortedSet(set) => set.memory(),
                Group::Paths(paths) => paths.memory(),
                Group::Stream(stream) => stream.memory(),
            }
    }

    fn len(&self) -> usize {
        match self {
            Group::Hash(hash) => hash.len(),
            Group::List(list) => list.len(),
            Group::Set(set) => set.len(),
            Group::SortedSet(set) => set.len(),
            Group::Paths(paths) => paths.len(),
            Group::Stream(stream) => stream.length + 1,
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Group::Hash(_) => "hash",
            Group::List(_) => "list",
            Group::Set(_) => "set",
            Group::SortedSet(_) => "zset",
            Group::Paths(_) => "pathhash",
            Group::Stream(_) => "stream",
        }
    }
}

impl Item {
    fn expiry(&self) -> i64 {
        self.end.time()
    }

    fn memory(&self) -> usize {
        let expiry = usize::from(self.expiry() != NEVER) * EXPIRY_MEMORY;
        let has_ending_fields = self.value().first_expiry() != NEVER;
        let field_expiry = usize::from(has_ending_fields) * FIELD_EXPIRY_MEMORY;
        ENTRY_MEMORY + self.block_memory() + expiry + field_expiry
    }

    fn block_memory(&self) -> usize {
        if self.is_short() {
            return 0;
        }
        let value = match self.value() {
            View::Text(text) => allocated(text.len()),
            View::Group(group) => group.memory(),
        };
        allocated(self.key().len()) + value
    }

    fn limited_memory(&self) -> usize {
        if MEMORY_LIMIT.load(Relaxed) > 0 {
            self.memory()
        } else {
            0
        }
    }

    fn note_freed(&self) {
        if let View::Group(group) = self.value()
            && group.is_freed_slowly()
        {
            counts::add(FREED_LARGE, 1);
        }
    }

    fn is_over(&self) -> bool {
        !self.is_unexpired() || self.value().has_ended()
    }

    fn is_unexpired(&self) -> bool {
        let expiry = self.expiry();
        expiry == NEVER || expiry > now() || replicas::sees_ended()
    }

    fn is_unexpired_at(&self, now: i64) -> bool {
        let expiry = self.expiry();
        expiry == NEVER || expiry > now
    }

    fn touch(&self) {
        black_box((self.key().len(), self.hash));
    }

    fn touch_key(&self) {
        if !self.is_short() {
            black_box(self.key().first().copied());
        }
    }

    fn touch_value(&self) {
        if self.is_short() {
            return;
        }
        black_box(self.value().kind());
        if let View::Text(text) = self.value() {
            black_box(text.first().copied());
        }
    }

    fn mark_used(&self) -> &Item {
        uses::note(&self.used);
        self
    }
}

impl Row for Item {
    fn key(&self) -> &[u8] {
        self.key()
    }

    fn hash(&self) -> u32 {
        self.hash
    }
}

impl Row for Field {
    fn key(&self) -> &[u8] {
        self.pair().0
    }

    fn hash(&self) -> u32 {
        match self {
            Field::Short { hash, .. } | Field::Long { hash, .. } => *hash,
        }
    }
}

impl Row for Member {
    fn key(&self) -> &[u8] {
        &self.name
    }

    fn hash(&self) -> u32 {
        self.hash
    }
}

impl<T> Default for Rows<T> {
    fn default() -> Self {
        Rows {
            items: Vec::new(),
            index: Vec::new(),
        }
    }
}

impl<T: Row> Rows<T> {
    fn with_room(count: usize) -> Self {
        let items = Vec::with_capacity(fitting::<T>(count));
        let index = Vec::new();
        Rows { items, index }
    }

    fn room(&self) -> usize {
        allocated(self.items.capacity() * size_of::<T>())
            + allocated(self.index.capacity() * size_of::<u32>())
    }

    fn first_slot(&self, hash: u32) -> usize {
        ((u64::from(hash) * self.index.len() as u64) >> 32) as usize
    }

    fn next_slot(&self, slot: usize) -> usize {
        let next = slot + 1;
        if next < self.index.len() { next } else { 0 }
    }

    fn position_bits(&self) -> u32 {
        u32::MAX >> (self.index.len() as u32).leading_zeros()
    }

    fn slot_content(&self, hash: u32, position: usize) -> u32 {
        let bits = self.position_bits();
        let marks = if bits > SHORT_POSITION {
            hash.swap_bytes()
        } else {
            hash
        };
        marks & !bits | position as u32
    }

    fn start_of(&self, content: u32) -> usize {
        let bits = self.position_bits();
        let first = self.first_slot(content & !bits);
        if bits <= SHORT_POSITION && first == self.first_slot(content | bits) {
            return first;
        }
        self.first_slot(self.items[(content & bits) as usize].hash())
    }

    fn find(&self, hash: u32, key: &[u8]) -> Option<usize> {
        let is_wanted = |item: &T| item.hash() == hash && item.key() == key;
        if self.index.is_empty() {
            return self.items.iter().position(is_wanted);
        }
        let bits = self.position_bits();
        let wanted = self.slot_content(hash, 0);
        let mut slot = self.first_slot(hash);
        while self.index[slot] != FREE {
            let position = (self.index[slot] & bits) as usize;
            if self.index[slot] & !bits == wanted && is_wanted(&self.items[position]) {
                return Some(position);
            }
            slot = self.next_slot(slot);
        }
        None
    }

    fn touch_slot(&self, hash: u32) {
        black_box(self.index.get(self.first_slot(hash)).copied());
        if self.index.is_empty() {
            self.touch_first();
        }
    }

    fn touch_first(&self) {
        black_box(self.items.first().map(Row::hash));
    }

    fn touch_after(&self, hash: u32) {
        if self.index.len() <= SHORT_POSITION as usize {
            return;
        }
        let slots = self.index.iter().skip(self.first_slot(hash));
        for content in slots.take_while(|content| **content != FREE) {
            let position = content & self.position_bits();
            black_box(self.items[position as usize].hash());
        }
    }

    fn is_at(&self, position: usize, hash: u32, key: &[u8]) -> bool {
        let item = &self.items[position];
        item.hash() == hash && item.key() == key
    }

    fn guess(&self, hash: u32) -> Option<&T> {
        self.items.get(self.guess_place(hash)?)
    }

    fn guess_place(&self, hash: u32) -> Option<usize> {
        if self.index.is_empty() {
            return self.items.iter().position(|item| item.hash() == hash);
        }
        let mut slot = self.first_slot(hash);
        let mut content = self.index[slot];
        let bits = self.position_bits();
        let wanted = self.slot_content(hash, 0);
        while content != FREE && content & !bits != wanted {
            slot = self.next_slot(slot);
            content = self.index[slot];
        }
        (content != FREE).then_some((content & bits) as usize)
    }

    fn find_slot(&self, hash: u32, content: u32) -> usize {
        let mut slot = self.first_slot(hash);
        while self.index[slot] != content {
            slot = self.next_slot(slot);
        }
        slot
    }

    fn slots_between(&self, first: usize, last: usize) -> usize {
        let missing = if last < first { self.index.len() } else { 0 };
        last + missing - first
    }

    fn free_slot(&mut self, mut free: usize) {
        let mut slot = self.next_slot(free);
        while self.index[slot] != FREE {
            let first = self.start_of(self.index[slot]);
            if self.slots_between(first, slot) >= self.slots_between(free, slot) {
                self.index[free] = self.index[slot];
                free = slot;
            }
            slot = self.next_slot(slot);
        }
        self.index[free] = FREE;
    }

    fn build_index(&mut self) {
        self.index = Vec::new();
        if self.items.len() >= NO_INDEX_LIMIT {
            let slots = (self.items.len() + self.items.len() / 4 + 1) * 4 / 3;
            self.index = vec![FREE; fitting::<u32>(slots)];
            self.fill_index();
        }
    }

    fn fill_index(&mut self) {
        for position in 0..self.items.len() {
            let hash = self.items[position].hash();
            let slot = self.find_slot(hash, FREE);
            self.index[slot] = self.slot_content(hash, position);
        }
    }

    fn push(&mut self, item: T) {
        if self.items.len() == self.items.capacity() {
            let count = self.items.len();
            let room = fitting::<T>(count + count / 8 + 1);
            self.items.reserve_exact(room - count);
        }
        if self.items.len() >= NO_INDEX_LIMIT && self.items.len() * 4 / 3 >= self.index.len() {
            self.build_index();
        }
        if !self.index.is_empty() {
            let slot = self.find_slot(item.hash(), FREE);
            self.index[slot] = self.slot_content(item.hash(), self.items.len());
        }
        self.items.push(item);
    }

    fn remove_at(&mut self, position: usize) -> T {
        if self.index.is_empty() {
            return self.items.swap_remove(position);
        }
        let last = self.items.len() - 1;
        let hash = self.items[position].hash();
        let free = self.find_slot(hash, self.slot_content(hash, position));
        let hash = self.items[last].hash();
        let moved = self.find_slot(hash, self.slot_content(hash, last));
        self.index[moved] = self.slot_content(hash, position);
        let item = self.items.swap_remove(position);
        self.free_slot(free);
        item
    }

    fn remove_many(&mut self, positions: &[u32]) -> (Vec<T>, Vec<u32>) {
        let kept = self.items.len() - positions.len();
        let mut moved = vec![0; positions.len()];
        for position in positions {
            if let Some(place) = (*position as usize).checked_sub(kept) {
                moved[place] = FREE;
            }
        }
        let free = positions
            .iter()
            .filter(|position| (**position as usize) < kept);
        let last = (kept..)
            .zip(&mut moved)
            .filter(|(_, place)| **place != FREE);
        for (position, (from, place)) in free.zip(last) {
            self.items.swap(*position as usize, from);
            *place = *position;
        }
        let removed = self.items.drain(kept..).collect();
        self.mend_index();
        (removed, moved)
    }

    fn mend_index(&mut self) {
        if self.has_much_room() {
            self.shrink();
        } else if !self.index.is_empty() {
            self.index.fill(FREE);
            self.fill_index();
        }
    }

    fn has_much_room(&self) -> bool {
        self.items.len() < self.items.capacity() / 4
    }

    fn shrink(&mut self) {
        if self.has_much_room() {
            self.items.shrink_to(self.items.len() * 2);
            self.build_index();
        }
    }
}

impl Table {
    fn count_new(&mut self) -> isize {
        let before = mem::replace(&mut self.counted, self.rows.items.len());
        self.counted as isize - before as isize
    }

    fn find(&self, hash: u64, key: &[u8]) -> Option<usize> {
        self.rows.find(hash as u32, key)
    }

    fn get(&self, hash: u64, key: &[u8]) -> Option<&Item> {
        self.item_at(self.find(hash, key)?)
    }

    fn unexpired_at(&self, position: usize) -> Option<&Item> {
        let item = &self.rows.items[position];
        if !item.is_unexpired() {
            self.note_past(position);
            return None;
        }
        Some(item)
    }

    fn item_at(&self, position: usize) -> Option<&Item> {
        Some(self.unexpired_at(position)?.mark_used())
    }

    #[cold]
    fn note_past(&self, position: usize) {
        self.past.borrow_mut().insert(position as u32);
    }

    #[cold]
    fn remove_past(&mut self) {
        let places = mem::take(self.past.get_mut());
        let places = places.into_iter().filter(|_| !replicas::leaves_ended());
        for position in places.map(|place| place as usize).rev() {
            let item = self.rows.items.get(position);
            if item.is_some_and(|item| !item.is_unexpired()) {
                let removed = self.remove_at(position);
                self.drop_later(Some(removed));
            }
        }
    }

    fn insert(&mut self, hash: u64, key: Key, value: Value, expiry: i64) -> Option<Item> {
        self.mark_changed(&key);
        let found = self.find(hash, &key);
        let before = found.map(|position| &self.rows.items[position]);
        let before = before.filter(|item| item.is_unexpired());
        let before = before.map(|item| item.value().kind());
        let was_present = before.is_some();
        if !was_present {
            self.note_move();
            if found.is_some() {
                events::tell(events::EXPIRED, self.number / SHARDS, &key);
            }
            events::note_new(self.number, &key);
        }
        if before.is_none_or(|kind| kind == "stream") {
            self.note_ready(&key, before.unwrap_or(value.view().kind()));
        }
        let before = found.map_or(End::new(NEVER), |position| self.rows.items[position].end);
        let position = found.unwrap_or(self.rows.items.len());
        let end = self.change_end(position, before, expiry);
        let item = Item::new(key, value, end, hash as u32);
        let before = found.map_or(NEVER, |position| {
            self.rows.items[position].value().first_expiry()
        });
        let after = item.value().first_expiry();
        self.change_field_end(position, before, after);
        let is_limited = MEMORY_LIMIT.load(Relaxed) > 0;
        if let Some(position) = found {
            let mut replaced = mem::replace(&mut self.rows.items[position], item);
            self.rows.items[position].keep_blocks(&mut replaced);
            if was_present {
                uses::keep(&replaced.used, &self.rows.items[position].used);
            }
            if is_limited {
                change_stored(replaced.memory(), self.rows.items[position].memory());
            }
            counts::add(EXPIRED, u64::from(!replaced.is_unexpired()));
            replaced.note_freed();
            return Some(replaced);
        }
        if is_limited {
            change_stored(0, item.memory());
        }
        let room = self.rows.items.capacity();
        self.rows.push(item);
        self.note_room(room);
        counts::add_to(self.number / SHARDS, counts::KEYS, 1);
        if self.rows.items.len() == 1 {
            self.note_filled();
        }
        None
    }

    fn note_move(&self) {
        if !copies::is_beside(self.number / SHARDS) {
            MOVES[self.number % SHARDS].fetch_add(1, Relaxed);
        }
    }

    fn note_room(&self, before: usize) {
        let after = self.rows.items.capacity();
        if before != after {
            room::change(self.number, before, after);
        }
        if after == 0 {
            self.lower_due(NEVER);
        }
    }

    fn note_filled(&self) {
        self.note_in(&FILLED, self.rows.items.is_empty());
    }

    fn note_ending(&self) {
        let is_empty = self.expiries.is_empty();
        if self.note_in(&ENDING, is_empty) {
            let added = [1, usize::MAX][usize::from(is_empty)];
            ENDING_SHARDS.0.fetch_add(added, Relaxed);
        }
    }

    fn note_in(&self, tables: &[Filled; DATABASES], is_empty: bool) -> bool {
        if MEMORY_LIMIT.load(Relaxed) == 0 {
            return false;
        }
        let shard = self.number % SHARDS;
        let word = &tables[self.number / SHARDS][shard / 64];
        let mark = 1 << (shard % 64);
        let before = if is_empty {
            word.fetch_and(!mark, Relaxed)
        } else {
            word.fetch_or(mark, Relaxed)
        };
        (before & mark == 0) != is_empty
    }

    fn insert_unless_past(
        &mut self,
        hash: u64,
        key: Key,
        value: Value,
        expiry: i64,
    ) -> Option<Item> {
        if removes_at_once(expiry, now) {
            return self.remove_as_expired(hash, &key);
        }
        self.insert(hash, key, value, expiry)
    }

    fn expire_unless_past(
        &mut self,
        hash: u64,
        key: &[u8],
        expiry: i64,
        now: i64,
    ) -> (bool, Option<Item>) {
        if removes_at_once(expiry, || now) {
            let removed = self.remove_as_expired(hash, key);
            return (removed.as_ref().is_some_and(Item::is_unexpired), removed);
        }
        (self.expire(hash, key, expiry), None)
    }

    fn remove_as_expired(&mut self, hash: u64, key: &[u8]) -> Option<Item> {
        let removed = self.remove(hash, key);
        let was_present = removed.as_ref().is_some_and(Item::is_unexpired);
        counts::add(EXPIRED, u64::from(was_present));
        if was_present {
            events::tell_ended(events::EXPIRED, self.number, key);
        }
        removed
    }

    fn remove(&mut self, hash: u64, key: &[u8]) -> Option<Item> {
        Some(self.remove_and_check(hash, key, true)?.0)
    }

    fn remove_replaced(&mut self, hash: u64, key: &[u8]) -> Option<Item> {
        let position = self.find(hash, key)?;
        self.note_removed_stream(position, key);
        let is_unexpired = self.rows.items[position].is_unexpired();
        let removed = self.take_out(position, is_unexpired);
        removed.note_freed();
        Some(removed)
    }

    fn remove_moved(&mut self, hash: u64, key: &[u8]) -> Option<Item> {
        let position = self.find(hash, key)?;
        self.note_removed_stream(position, key);
        Some(self.take_out(position, true))
    }

    fn note_removed_stream(&mut self, position: usize, key: &[u8]) {
        if self.rows.items[position].value().kind() == "stream" {
            self.note_ready(key, "stream");
        }
    }

    fn remove_and_check(&mut self, hash: u64, key: &[u8], is_later: bool) -> Option<(Item, bool)> {
        let position = self.find(hash, key)?;
        let is_unexpired = self.rows.items[position].is_unexpired();
        self.note_removed_stream(position, key);
        counts::add(EXPIRED, u64::from(!is_unexpired));
        let item = self.take_out(position, is_unexpired);
        if is_later {
            item.note_freed();
        }
        Some((item, is_unexpired))
    }

    fn remove_at(&mut self, position: usize) -> Item {
        let is_unexpired = self.rows.items[position].is_unexpired();
        self.remove_known(position, is_unexpired)
    }

    fn remove_known(&mut self, position: usize, is_unexpired: bool) -> Item {
        counts::add(EXPIRED, u64::from(!is_unexpired));
        let removed = self.take_out(position, is_unexpired);
        removed.note_freed();
        removed
    }

    fn take_out(&mut self, position: usize, is_unexpired: bool) -> Item {
        self.note_move();
        let item = self.rows.remove_at(position);
        let room = self.rows.items.capacity();
        self.rows.shrink();
        self.note_room(room);
        if self.rows.items.is_empty() {
            self.note_filled();
        }
        counts::add_to(self.number / SHARDS, counts::KEYS, -1);
        self.change_end(position, item.end, NEVER);
        self.change_field_end(position, item.value().first_expiry(), NEVER);
        self.move_ends(position);
        let memory = match item.value() {
            View::Text(_) => item.limited_memory(),
            View::Group(_) => item.memory(),
        };
        change_stored(memory, 0);
        if is_unexpired {
            self.mark_changed(item.key());
            events::note_removed(self.number, item.key());
        } else {
            self.mark_removed(item.key(), item.expiry());
            events::tell_ended(events::EXPIRED, self.number, item.key());
        }
        item
    }

    fn sample(&mut self, policy: u8, wanted: usize, found: &mut BTreeSet<Candidate>) -> usize {
        if policy == SOONEST {
            let soonest = self.find_soonest();
            found.extend(soonest.and_then(|position| self.candidate(position, policy)));
            return self.expiries.len();
        }
        let (count, all) = (self.expiries.len(), self.rows.items.len());
        if !takes_all(policy) && count * LOOKS < all {
            let (before, after) = (self.expiries.iter(), self.expiries.iter());
            let places = after
                .skip(random() % count.max(1))
                .chain(before)
                .take(count);
            self.choose(places.map(|due| due.position()), policy, wanted, found)
        } else {
            let start = random() % all.max(1);
            let places = (start..all).chain(0..start).take(wanted * LOOKS);
            self.choose(places, policy, wanted, found)
        }
    }

    fn choose(
        &self,
        places: impl Iterator<Item = usize>,
        policy: u8,
        wanted: usize,
        found: &mut BTreeSet<Candidate>,
    ) -> usize {
        let candidates = places.filter_map(|position| self.candidate(position, policy));
        let candidates = candidates.take(wanted);
        candidates.map(|candidate| found.insert(candidate)).count()
    }

    fn candidate(&self, position: usize, policy: u8) -> Option<Candidate> {
        let rank = uses::break_tie(self.rank(position, policy)?, policy);
        Some((rank, self.number, position))
    }

    fn rank(&self, position: usize, policy: u8) -> Option<i64> {
        let item = self.rows.items.get(position)?;
        let end = item.end.time();
        let rank = match policy {
            SOONEST => end,
            LEAST_USED | LEAST_USED_ENDING => uses::rank(item.used.load(Relaxed)),
            ANY | ANY_ENDING => 0,
            _ => item.used.load(Relaxed).into(),
        };
        (takes_all(policy) || end != NEVER).then_some(rank)
    }

    fn find_soonest(&mut self) -> Option<usize> {
        loop {
            let due = *self.expiries.first()?;
            let position = due.position();
            if self.rows.items[position].end.time() == due.expiry() {
                return Some(position);
            }
            self.hold_whole_end(position);
        }
    }

    fn remove_sample(&mut self, rank: i64, position: usize, policy: u8) -> Option<Item> {
        let found = self.rank(position, policy);
        found.filter(|found| *found == uses::without_tie(rank, policy))?;
        let is_unexpired = self.rows.items[position].is_unexpired();
        counts::add(EVICTED, u64::from(is_unexpired));
        let removed = tracking::without_client(|| self.remove_known(position, is_unexpired));
        if is_unexpired {
            events::tell_ended((b'e', "evicted"), self.number, removed.key());
        }
        Some(removed)
    }

    fn change_end(&mut self, position: usize, before: End, after: i64) -> End {
        counts::change_end(self.number / SHARDS, before.time(), after);
        let later = before.later(after);
        later.unwrap_or_else(|| self.hold_end(position, before, after))
    }

    fn hold_end(&mut self, position: usize, before: End, after: i64) -> End {
        let was_empty = self.expiries.is_empty();
        change_due(&mut self.expiries, position, before.held(), after);
        if self.expiries.is_empty() != was_empty {
            self.note_ending();
        }
        self.note_due(after);
        End::new(after)
    }

    fn hold_whole_end(&mut self, position: usize) {
        let end = self.rows.items[position].end;
        self.rows.items[position].end = self.hold_end(position, end, end.time());
    }

    fn move_ends(&mut self, position: usize) {
        if let Some(item) = self.rows.items.get(position) {
            let last = self.rows.items.len();
            move_due(&mut self.expiries, item.end.held(), last, position);
            let first = item.value().first_expiry();
            move_due(&mut self.field_expiries, first, last, position);
        }
    }

    fn due(&self) -> &'static AtomicI64 {
        &DUE[self.number / SHARDS][self.number % SHARDS]
    }

    fn group_due(&self) -> &'static AtomicI64 {
        &GROUPS_DUE[self.number / SHARDS][self.number % SHARDS / GROUP]
    }

    fn first_due(&self) -> i64 {
        let firsts = [self.expiries.first(), self.field_expiries.first()];
        let firsts = firsts.into_iter().flatten().map(|due| due.expiry());
        firsts.min().unwrap_or(i64::MAX)
    }

    fn note_due(&self, time: i64) {
        if time != NEVER {
            self.lower_due(time);
        }
    }

    fn lower_due(&self, time: i64) {
        if time < self.due().load(Relaxed) {
            self.due().store(time, Relaxed);
            self.group_due().fetch_min(time, Release);
        }
    }

    fn drop_later(&mut self, replaced: Option<Item>) {
        if replaced.is_some() {
            self.lower_due(NEVER);
        }
        self.replaced.extend(replaced);
    }

    fn change_field_end(&mut self, position: usize, before: i64, after: i64) {
        change_due(&mut self.field_expiries, position, before, after);
        self.note_due(after);
        counts::change_field_end(self.number / SHARDS, before, after);
    }

    fn expire(&mut self, hash: u64, key: &[u8], expiry: i64) -> bool {
        let Some(position) = self.find(hash, key) else {
            return false;
        };
        if self.unexpired_at(position).is_none() {
            return false;
        }
        let item = &self.rows.items[position];
        let (memory, before) = (item.memory(), item.end);
        item.mark_used();
        let end = self.change_end(position, before, expiry);
        let item = &mut self.rows.items[position];
        item.end = end;
        change_stored(memory, item.memory());
        self.mark_changed(key);
        true
    }

    fn remove_expired(&mut self, now: i64) -> Vec<Item> {
        let mut removed = Vec::new();
        for _ in 0..REMOVED_TOGETHER {
            let Some(position) = self.first_held(now) else {
                break;
            };
            if self.rows.items[position].end.time() <= now {
                removed.push(self.remove_at(position));
            } else {
                self.hold_whole_end(position);
            }
        }
        removed
    }

    fn first_held(&self, now: i64) -> Option<usize> {
        let first = self.expiries.first().filter(|due| due.expiry() <= now);
        first.map(|due| due.position())
    }
}

fn main() -> Result<()> {
    let words = env::args_os().skip(1).map(OsString::into_encoded_bytes);
    let arguments = read_arguments(&words.collect::<Vec<_>>())?;
    LazyLock::force(&counts::STARTED);
    limits::fit_to_open_files();
    apply(&arguments.changes)?;
    begin(arguments).or_else(|error| {
        log_file::write(log_file::WARNING, &format!("Error: {error:?}"));
        std::process::exit(1)
    })
}

fn begin(arguments: Arguments) -> Result<()> {
    let port = arguments.port.ok_or(USAGE)?;
    let (addresses, primary) = (arguments.addresses, arguments.primary);
    if arguments.allows_debug {
        operating::DEBUG_ALLOWED.get_or_init(|| ());
    }
    if let Some(limit) = env::var_os("MAX_MEMORY") {
        let limit = limit.to_str().and_then(read_memory_limit);
        let limit = limit.filter(|limit| *limit > 0);
        let limit = limit.ok_or("MAX_MEMORY must be a size such as 100mb or 1gb")?;
        MEMORY_LIMIT.store(limit, Relaxed);
    }
    if let Some(password) = env::var_os("PASSWORD").filter(|password| !password.is_empty()) {
        let password = password.into_encoded_bytes();
        users::set_password(&password);
        *hold(&PASSWORD) = password;
    }
    user_file::load_first()?;
    renamed::start();
    let is_safe = users::needs_login() || addresses.iter().all(Address::is_loopback);
    is_safe.then_some(()).ok_or(PASSWORD_NEEDED)?;
    replicas::PORT.store(port, Relaxed);
    let settings = arguments.is_cluster.then_some(arguments.settings);
    let links = settings.map(|settings| cluster::start(port, settings));
    let links = links.transpose()?;
    slot_stats::switch(slot_stats::is_on());
    open(0);
    memory_reports::note_start();
    saving::load()?;
    cluster::remove_unowned();
    let mut workers = Vec::new();
    for _ in 0..thread::available_parallelism()?.get() {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .thread_stack_size(STACK)
            .enable_all()
            .event_interval(128)
            .max_io_events_per_tick(64)
            .build()?;
        workers.push(runtime);
    }
    let handles = workers.iter().map(|runtime| runtime.handle().clone());
    scripts::WORKERS.get_or_init(|| handles.collect());
    listening::open_unix_socket(arguments.unix_socket)?;
    listening::open(addresses, port)?;
    pid_file::write();
    let entered = workers[0].enter();
    ending::end_on_signal()?;
    if let Some([host, port]) = primary {
        replicas::follow_from_start(&host, &port)?;
    }
    drop(entered);
    listening::start();
    if let Some(links) = links {
        thread::spawn(move || links.block_on(pending::<()>()));
    }
    remove_expired()
}

struct Arguments {
    port: Option<u16>,
    addresses: Vec<Address>,
    unix_socket: UnixSocket,
    is_cluster: bool,
    allows_debug: bool,
    settings: cluster::Settings,
    primary: Option<[String; 2]>,
    changes: Vec<Key>,
}

fn is_yes(value: &str) -> Option<bool> {
    ["yes", "no"].contains(&value).then_some(value == "yes")
}

impl Arguments {
    fn new() -> Arguments {
        Arguments {
            port: None,
            addresses: vec![Address::loopback()],
            unix_socket: UnixSocket::default(),
            is_cluster: false,
            allows_debug: false,
            settings: cluster::Settings {
                bus_port: None,
                file: "nodes.conf".into(),
            },
            primary: None,
            changes: Vec::new(),
        }
    }

    fn change(&mut self, name: &str, value: &[u8]) {
        self.changes.extend([name.as_bytes().into(), value.into()]);
    }

    fn read(&mut self, name: &str, values: &[Vec<u8>]) -> Option<bool> {
        let value = values.first().filter(|_| values.len() == 1);
        if name == "save" {
            return saving::add_points(values).map(|()| true);
        }
        if name == limits::OUTPUT {
            (!values.is_empty()).then_some(())?;
            let read = limits::read_output(&values.join(&b' '));
            return read.ok().map(limits::follow_output).map(|()| true);
        }
        if name == calls::PERCENTILES {
            let is_spaced = values.len() > 1 && values.iter().any(|value| value.contains(&b' '));
            let text = (!is_spaced).then(|| values.join(&b' '))?;
            self.change(name, &text);
            return Some(true);
        }
        if name == measures::SETTINGS[measures::QUEUE].name {
            let setting = &measures::SETTINGS[measures::QUEUE];
            setting.set(setting.read(value?).ok()?);
            return Some(true);
        }
        if name == log_file::LEVEL {
            log_file::choose(log_file::read_level(value?).ok()?);
            return Some(true);
        }
        if ending::SIGNALS.contains(&name) {
            self.change(name, &values.join(&b' '));
            return Some(true);
        }
        if operating::is_changeable(settings::find_name(name)) {
            self.change(settings::find_name(name), value?);
            return Some(true);
        }
        let values = values
            .iter()
            .map(|value| String::from_utf8(value.clone()).ok());
        let values: Vec<_> = values.collect::<Option<_>>()?;
        match name {
            "bind" => {
                self.addresses = listening::read_addresses(&values.join(" "))?;
                return Some(true);
            }
            "user" | "role" => {
                let values = values.iter().map(String::as_str);
                user_file::give([name].into_iter().chain(values));
                return Some(true);
            }
            "replicaof" | "slaveof" => {
                let primary: [String; 2] = values.try_into().ok()?;
                let is_nobody = primary.join(" ").eq_ignore_ascii_case("no one");
                self.primary = (!is_nobody).then_some(primary);
                return Some(true);
            }
            "rename-command" => {
                let [from, to]: &[String; 2] = values.as_slice().try_into().ok()?;
                return renamed::rename(from, to).map(|()| true);
            }
            _ => {}
        }
        let value = values.first().filter(|_| values.len() == 1);
        let settings = &mut self.settings;
        match name {
            "port" => self.port = Some(value?.parse().ok()?),
            "unixsocket" => self.unix_socket.path = value?.clone(),
            "unixsocketgroup" => self.unix_socket.group = value?.clone(),
            "unixsocketperm" => self.unix_socket.rights = listening::read_rights(value?)?,
            "dir" => env::set_current_dir(value?).ok()?,
            "dbfilename" => saving::name_file(value?)?,
            "aclfile" => user_file::PATH.set(value?.clone()).ok()?,
            log_file::SETTING => log_file::start(value?)?,
            valkey_format::SUMS_SETTING => {
                let writes = cluster::read_switch(value?.as_bytes()).ok()?;
                valkey_format::WRITES_SUMS.store(writes, Relaxed);
            }
            pid_file::SETTING => pid_file::PATH.set(value?.clone()).ok()?,
            "cluster-port" => settings.bus_port = Some(value?.parse().ok()?),
            "cluster-config-file" => settings.file = value?.clone(),
            "cluster-enabled" => self.is_cluster = is_yes(value?)?,
            "enable-debug-command" => self.allows_debug = is_yes(value?)?,
            _ => return Some(false),
        }
        Some(true)
    }

    fn read_line(&mut self, line: &Line) -> std::result::Result<(), String> {
        let name = String::from_utf8_lossy(&line.words[0]).to_lowercase();
        let values = &line.words[1..];
        if left_out::read(&name, values, &line.place)? {
            return Ok(());
        }
        let error = || format!("wrong value for {name}");
        let is_known = self.read(&name, values).ok_or_else(error)?;
        let error = || format!("hotkeep has no setting {name}");
        is_known.then_some(()).ok_or_else(error)
    }
}

fn read_arguments(words: &[Vec<u8>]) -> Result<Arguments> {
    let mut arguments = Arguments::new();
    let is_name = |word: &Vec<u8>| word.starts_with(b"--");
    let file = words.first().filter(|word| !is_name(word));
    let path = file.map(|path| String::from_utf8_lossy(path));
    let lines = path.map(|path| config_file::read(&path)).transpose()?;
    let mut lines = lines.unwrap_or_default();
    for words in words[usize::from(file.is_some())..].chunk_by(|_, word| !is_name(word)) {
        let mut words = words.to_vec();
        words[0] = words[0].strip_prefix(b"--").ok_or(USAGE)?.to_vec();
        let place = ARGUMENTS.into();
        config_file::add_argument(Line { words, place }, &mut lines)?;
    }
    let mut lines = config_file::keep_last(lines);
    lines.sort_by_key(|line| {
        let is_it = |name: &&str| line.words[0].eq_ignore_ascii_case(name.as_bytes());
        EARLY.iter().position(is_it).unwrap_or(EARLY.len())
    });
    for line in lines {
        let usage = [String::new(), format!("; {USAGE}")];
        let usage = &usage[usize::from(line.place == ARGUMENTS)];
        let read = arguments.read_line(&line);
        read.map_err(|reason| format!("wrong setting in {}: {reason}{usage}", line.place))?;
    }
    Ok(arguments)
}

fn apply(changes: &[Key]) -> Result<()> {
    let changed = operating::change_settings(changes, &mut Locks::new(0));
    changed.map_err(|error| error.trim_start_matches("-ERR ").trim_end().into())
}

fn read_memory_limit(text: &str) -> Option<usize> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let (number, unit) = text.split_at(digits);
    let unit = match unit.to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" => 1000,
        "kb" => 1 << 10,
        "m" => 1_000_000,
        "mb" => 1 << 20,
        "g" => 1_000_000_000,
        "gb" => 1 << 30,
        _ => return None,
    };
    number.parse::<usize>().ok()?.checked_mul(unit)
}

fn read_memory_policy(text: &[u8]) -> Outcome<u8> {
    let is_one = |policy: &str| text.eq_ignore_ascii_case(policy.as_bytes());
    let ours = POLICY_NAMES.into_iter().position(is_one);
    ours.map(|policy| policy as u8).ok_or(UNKNOWN_POLICY)
}

fn is_full(request: &[Key]) -> bool {
    let limit = MEMORY_LIMIT.load(Relaxed);
    let added = || request.iter().map(|part| part.len()).sum();
    let policy = POLICY.load(Relaxed);
    limit > 0
        && !can_remove(policy)
        && !copies::holds_data()
        && counted().saturating_add(added()) > limit
}

fn counted() -> usize {
    STORED.0.load(Relaxed).saturating_add(TEXTS.load(Relaxed))
}

fn change_texts(before: usize, after: usize, is_limited: bool) -> Outcome<()> {
    let limit = MEMORY_LIMIT.load(Relaxed);
    let is_limited = is_limited && after > before && limit > 0 && !copies::holds_data();
    let most = [usize::MAX, limit][usize::from(is_limited)];
    let change = |texts| {
        let texts = texts - before + after;
        let all = STORED.0.load(Relaxed).saturating_add(texts);
        (all <= most).then_some(texts)
    };
    let changed = TEXTS.try_update(Relaxed, Relaxed, change);
    changed.map(drop).or(Err(OUT_OF_MEMORY))
}

fn takes_all(policy: u8) -> bool {
    matches!(policy, ALL_KEYS | LEAST_USED | ANY)
}

fn can_remove(policy: u8) -> bool {
    match policy {
        _ if importing::is_on() => false,
        _ if TEXTS.load(Relaxed) >= MEMORY_LIMIT.load(Relaxed) => false,
        ALL_KEYS | LEAST_USED | ANY => true,
        KEEPS_DATA => false,
        _ => ENDING_SHARDS.0.load(Relaxed) > 0,
    }
}

fn is_refused(name: &[u8], request: &[Key]) -> bool {
    is_full(request) && commands::needs_room(name, request)
}

fn is_refused_now(request: &[Key]) -> bool {
    let is_added = || {
        let (name, length) = read_name(&request[0]);
        commands::needs_room(&name[..length], request)
    };
    is_full(request) && is_added()
}

fn removes_at_once(expiry: i64, now: impl FnOnce() -> i64) -> bool {
    expiry != NEVER && !replicas::is_following() && !importing::is_on() && expiry <= now()
}

fn remove_expired() -> ! {
    let start = Instant::now();
    let mut seen = None;
    let mut looked = 0;
    loop {
        let time = start.elapsed().as_millis() / REMOVE_PAUSE.as_millis();
        CLOCK.store(CLOCK_START.wrapping_add(time as u32), Relaxed);
        if operating::IS_PAUSED.load(Relaxed) {
            thread::sleep(REMOVE_PAUSE);
            continue;
        }
        copies::free_left();
        tracking::sweep();
        clients::evict();
        clients::end_slow();
        if looked != start.elapsed().as_secs() {
            looked = start.elapsed().as_secs();
            clients::end_idle();
            clients::note_largest(looked);
        }
        saving::save_when_due();
        if !remove_due(operating::removal_time()) {
            counts::sample_rate();
            counts::note_peak(&mut seen);
            thread::sleep(REMOVE_PAUSE);
        }
    }
}

fn find_due(now: i64) -> Vec<&'static Shard> {
    let mut found = Vec::new();
    for (database, shards) in DATA.iter().enumerate() {
        let shards = shards
            .get()
            .into_iter()
            .flat_map(|shards| shards.chunks(GROUP));
        let dues = DUE[database].chunks(GROUP).zip(&GROUPS_DUE[database]);
        for (shards, (dues, first)) in shards.zip(dues) {
            if first.load(Relaxed) <= now {
                find_due_in(shards, dues, first, now, &mut found);
            }
        }
    }
    found
}

fn find_due_in(
    shards: &'static [Shard],
    dues: &[AtomicI64],
    first: &AtomicI64,
    now: i64,
    found: &mut Vec<&'static Shard>,
) {
    DUE_TURNS.fetch_add(1, SeqCst);
    first.swap(i64::MAX, SeqCst);
    let mut next = i64::MAX;
    for (shard, due) in shards.iter().zip(dues) {
        let due = due.load(Relaxed);
        if due <= now {
            found.push(shard);
        }
        next = next.min(due);
    }
    first.fetch_min(next, SeqCst);
    DUE_TURNS.fetch_add(1, SeqCst);
}

fn has_due(database: usize, now: i64) -> bool {
    let turns = DUE_TURNS.load(SeqCst);
    let mut firsts = GROUPS_DUE[database][..shard_count() / GROUP].iter();
    let is_due = firsts.any(|first| first.load(SeqCst) <= now);
    is_due || turns % 2 == 1 || DUE_TURNS.load(SeqCst) != turns
}

fn remove_due(now: i64) -> bool {
    let mut held = Duration::ZERO;
    let has_more = remove_in_rounds(now, &mut held);
    measures::note_spike("expire-cycle", held);
    has_more
}

fn remove_in_rounds(now: i64, held: &mut Duration) -> bool {
    let mut due = find_due(now);
    for _ in 0..REMOVE_ROUNDS {
        due.retain(|shard| (0..REMOVED_IN_TURN).all(|_| shard.remove_ended(held)));
        if due.is_empty() {
            return false;
        }
        thread::sleep(LOCK_PAUSE);
    }
    true
}

fn is_over_limit() -> bool {
    let limit = MEMORY_LIMIT.load(Relaxed);
    limit > 0 && !copies::holds_data() && counted() > limit
}

fn removal_limit() -> Duration {
    let tenacity = measures::SETTINGS[TENACITY].get();
    let step = Duration::from_micros(50);
    match tenacity {
        MOST_TENACITY => Duration::MAX,
        0..=EVEN_TENACITY => step * tenacity as u32,
        _ => {
            (step * EVEN_TENACITY as u32).mul_f64(1.15_f64.powi((tenacity - EVEN_TENACITY) as i32))
        }
    }
}

async fn make_room() {
    if remove_for(removal_limit()).await || REMOVES_MORE.swap(true, Relaxed) {
        return;
    }
    let remove_more = async {
        while !remove_for(removal_limit()).await {
            yield_now().await;
        }
        REMOVES_MORE.store(false, Relaxed);
    };
    tokio::spawn(remove_more);
}

async fn remove_for(limit: Duration) -> bool {
    let start = Instant::now();
    let (mut tried, mut is_done) = (0, true);
    while is_over_limit() && !pause::is_on() {
        let policy = POLICY.load(Relaxed);
        if !can_remove(policy) {
            break;
        }
        unused::remove(policy);
        tried += 1;
        if tried % REMOVED_TOGETHER == 0 {
            if start.elapsed() >= limit {
                is_done = false;
                break;
            }
            let_others_read().await;
        }
    }
    if tried > 0 {
        measures::note_spike("eviction-cycle", start.elapsed());
    }
    is_done
}

fn choose_filled(filled: &Filled) -> Option<usize> {
    let filled = &filled[..shard_count() / 64];
    let shard = random() % shard_count();
    if filled[shard / 64].load(Relaxed) >> (shard % 64) & 1 == 1 {
        return Some(shard);
    }
    let words = filled.iter().map(|word| word.load(Relaxed));
    let count = words.clone().map(u64::count_ones).sum::<u32>() as usize;
    let mut left = random() % count.max(1);
    words.enumerate().find_map(|(number, word)| {
        let ones = word.count_ones() as usize;
        if left >= ones {
            left -= ones;
            return None;
        }
        let mut bits = (0..64).filter(|bit| word >> bit & 1 == 1);
        bits.nth(left).map(|bit| number * 64 + bit)
    })
}

fn random() -> usize {
    RandomState::new().hash_one(()) as usize
}

fn allocated(length: usize) -> usize {
    let least = if length > 8 { 16 } else { 8 };
    let step = (length.next_power_of_two() / 8).clamp(least, 4096);
    (length + step - 1) & !(step - 1)
}

fn fitting<T>(count: usize) -> usize {
    allocated(count * size_of::<T>()) / size_of::<T>()
}

fn change_stored(before: usize, after: usize) {
    if before != after && MEMORY_LIMIT.load(Relaxed) > 0 {
        STORED.0.fetch_add(after.wrapping_sub(before), Relaxed);
    }
}

fn now() -> i64 {
    if let Some(time) = scripts::frozen_time() {
        return time.as_millis() as i64;
    }
    let time = SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default();
    time.as_millis() as i64
}

fn lock_shard(hash: u64, held: &mut Locks) -> Option<Access<'_>> {
    lock_table(held.database * SHARDS + find_shard(hash), held)
}

fn lock_table(number: usize, held: &mut Locks) -> Option<Access<'_>> {
    if held.in_script && !held.tables.has(number) {
        keys::lock_tables([number].into(), held)?;
    }
    match held.tables.find(number) {
        Ok(place) => Some(Access::Held(held.tables.at(place))),
        Err(_) => find_table(number)?.wait().map(Access::Taken),
    }
}

fn wait_for<T>(lock: &'static Mutex<T>, gives_way: bool) -> Option<Option<MutexGuard<'static, T>>> {
    let mut tries = 0;
    loop {
        match lock.try_lock() {
            Err(TryLockError::WouldBlock) if scripts::is_busy() => {
                scripts::REFUSED.set(true);
                return None;
            }
            Err(TryLockError::WouldBlock) if gives_way && scripts::is_straying() => {
                return Some(None);
            }
            Err(TryLockError::WouldBlock) => {
                tries += 1;
                if tries < SPINS {
                    spin_loop();
                } else {
                    thread::sleep(LOCK_PAUSE);
                }
            }
            result => return result.ok().map(Some),
        }
    }
}

fn find_table(number: usize) -> Option<&'static Shard> {
    let shards = DATA[number / SHARDS].get()?;
    shards.get(number % SHARDS)
}

fn open(database: usize) {
    if DATA[database].get().is_none() {
        let is_free = scripts::frozen_time().is_none();
        let first = find_table(0).filter(|_| is_free).map(Shard::wait);
        scripts::REFUSED.set(false);
        create(database);
        drop(first);
    }
}

fn create(database: usize) {
    DATA[database].get_or_init(|| {
        let tables = (0..shard_count()).map(|shard| {
            let number = database * SHARDS + shard;
            Shard(Mutex::new(Table {
                number,
                ..Table::default()
            }))
        });
        tables.collect()
    });
}

fn hash_key(key: &[u8]) -> u64 {
    let hash = hash_bytes(key);
    if cluster::is_on() {
        return hash & 0xffff_ffff | (find_slot(key) as u64) << 32;
    }
    hash
}

fn hash_member(name: &[u8]) -> u32 {
    hash_bytes(name) as u32
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = HASHER.build_hasher();
    hasher.write(bytes);
    hasher.finish()
}

fn shard_count() -> usize {
    if cluster::is_on() { SLOTS } else { 1024 }
}

fn database_count() -> usize {
    if cluster::is_on() { 1 } else { BESIDE }
}

fn find_shard(hash: u64) -> usize {
    (hash >> 32) as usize & (shard_count() - 1)
}

async fn accept(listener: Door) {
    let mut taken = 0;
    loop {
        if let Ok((stream, address)) = listener.accept().await {
            let client = Client::new(&stream, address, false);
            let is_full = client.is_none();
            match client.filter(|_| !listening::denies(address.ip())) {
                Some(client) => start(stream, client),
                None => drop(tokio::spawn(limits::refuse(stream, address, is_full))),
            }
        } else {
            sleep(ACCEPT_PAUSE).await;
        }
        taken += 1;
        if taken >= measures::SETTINGS[NEW_CLIENTS].get() {
            taken = 0;
            yield_now().await;
        }
    }
}

fn start(mut stream: TcpStream, mut client: Client) {
    counts::add(CONNECTIONS, 1);
    let task = client.task.clone();
    let listed = client.listed.clone();
    let served = async move { serve(&mut stream, &mut client).await };
    let served = importing::serve(listed, served);
    task.get_or_init(|| tokio::spawn(served).abort_handle());
}

async fn serve(stream: &mut TcpStream, client: &mut Client) -> Result<()> {
    if !listening::is_unix(client.address) {
        stream.set_nodelay(true)?;
        listening::keep_alive(stream);
    }
    let (input, output) = stream.split();
    let mut input = Reader::new(input, client.listed.clone());
    let mut output = Writer::new(output, client.listed.clone());
    let mut logged_in = !users::needs_login();
    let mut transaction = None::<Transaction>;
    let mut watching = Watching::default();
    client.listed.note_watched(&watching.watched);
    let mut replies = Vec::new();
    let mut request = Vec::new();
    let mut meter = Meter::default();
    let mut fetched = 0;
    let mut link = None;
    loop {
        if input.buffer().is_empty() {
            input.start_request();
            if !replies.is_empty() {
                let_others_read().await;
                client.listed.note(ROOM, replies.capacity());
                send(&mut output, &mut replies).await?;
                client.listed.note(ROOM, replies.capacity());
            }
            if client.subscriptions.is_none() {
                if wait_for_input(&mut input, client).await? {
                    meter.begin(Instant::now(), client);
                } else {
                    client.take_offer();
                }
            }
        }
        let read = if logged_in && let Some(length) = read_buffered(input.buffer(), &mut request) {
            input.skip(length);
            Ok(())
        } else {
            request.clear();
            meter.expect_long();
            input.start_request();
            let limit = transaction
                .as_ref()
                .map_or(REQUEST_LIMIT, |open| open.memory_left);
            let queued = transaction.as_ref().map_or(0, Transaction::memory) as usize;
            let input = (&mut input).take(limit);
            let mut next = Box::pin(read_measured(input, logged_in, Some(queued)));
            let read = match poll_fn(|context| Poll::Ready(next.as_mut().poll(context))).await {
                Poll::Ready(read) => read,
                Poll::Pending => loop {
                    meter.pause();
                    if !replies.is_empty() {
                        let_others_read().await;
                        send(&mut output, &mut replies).await?;
                    }
                    let waited = client.finish_or_take_messages(next.as_mut(), &mut replies);
                    if let Some(read) = waited.await {
                        break read;
                    }
                    client.listed.note_use(Instant::now());
                },
            };
            read.map(|read| request = meter.expect_length(read))
        };
        renamed::restore(&mut request);
        client.follow_users();
        let mut writing = None;
        let mut is_plain = false;
        let mut answered = match read {
            Ok(()) if request.is_empty() => {
                client.end_skip();
                continue;
            }
            Ok(())
                if logged_in
                    && client.is_unlimited
                    && cluster::is_on()
                    && *request[0] == *cluster::MESSAGE =>
            {
                let stream = input.socket().as_ref();
                cluster::receive(&request[1..], stream, &mut link, &client.task)
            }
            Ok(()) => {
                let is_usual =
                    logged_in && transaction.is_none() && client.is_usual() && is_usual();
                let mut position = 0;
                if !is_usual {
                    if transaction.is_none() {
                        replicas::catch_up(&request).await;
                    }
                    writing = loop {
                        let open = transaction.as_ref();
                        let is_held = pause::holds(&request, open);
                        if logged_in && is_held && !is_redirected(&request, client) {
                            send(&mut output, &mut replies).await?;
                            client.listed.set(BLOCKED, true);
                            Box::pin(pause::wait(&request, open)).await;
                            client.listed.set(BLOCKED, false);
                        }
                        let writing = failover::start_write(&request, open).await;
                        let is_held = logged_in && pause::holds(&request, open);
                        if !is_held || is_redirected(&request, client) {
                            break writing;
                        }
                    };
                    position = replicas::position();
                }
                let before = replies.len();
                let is_quick = meter.is_quick(&request, client);
                is_plain = is_quick && is_usual && !is_refused_now(&request);
                if !is_plain {
                    input.start_request();
                    client.listed.note_words(&request);
                }
                let is_refused =
                    !is_quick && meter.watch(&request, transaction.is_some(), client, &mut replies);
                fetched = usize::saturating_sub(fetched, 1);
                let reads_ahead = is_plain || is_usual && is_script(&request[0]);
                if reads_ahead && fetched == 0 && !input.buffer().is_empty() {
                    fetched = fetch_ahead(input.buffer(), client.database).unwrap_or(0);
                }
                let ends_choice = client.is_chosen && !request[0].eq_ignore_ascii_case(b"CLIENT");
                scripts::REFUSED.set(false);
                let plain = is_plain.then(|| answer_plain(&mut request, client, &mut replies));
                let plain = plain.flatten();
                is_plain = plain.is_some();
                let answered = if is_refused {
                    Some(())
                } else if let Some(answered) = plain {
                    answered
                } else {
                    scripts::REFUSED.set(false);
                    answer(
                        &mut request,
                        &mut logged_in,
                        &mut transaction,
                        &mut watching,
                        client,
                        &mut output,
                        &mut replies,
                    )
                    .await
                };
                let is_refused = scripts::REFUSED.take();
                replies.truncate([replies.len(), before][usize::from(is_refused)]);
                let busy = scripts::busy_reply().as_bytes();
                replies.extend(&busy[..busy.len() * usize::from(is_refused)]);
                let answered = answered.or(is_refused.then_some(()));
                client.is_refused |= is_refused;
                client.is_chosen &= !ends_choice || transaction.is_some();
                let is_counted = is_quick && transaction.is_none();
                if !is_counted || replies.get(before) == Some(&b'-') {
                    let is_sent = mem::take(&mut client.is_sent);
                    let start = [before, replies.len()][usize::from(is_sent)];
                    let reply = replies.get(start..).unwrap_or_default();
                    meter.uncount(is_quick);
                    if transaction.is_some() && reply == QUEUED
                        || calls::note(meter.command(), &request, reply, client)
                    {
                        meter.leave_out(is_quick);
                    }
                }
                let added = replies.len().saturating_sub(before);
                if meter.is_noted(added) {
                    let is_hidden = !logged_in || meter.was_open() && transaction.is_some();
                    meter.note(&request, client, added, is_hidden);
                }
                if !is_plain {
                    let queued = transaction.as_ref().map(|open| open.requests.len());
                    client.listed.note_open(queued, watching.count());
                    let memory = transaction.as_ref().map_or(0, Transaction::memory);
                    client.listed.note_kept(memory, watching.memory());
                    if writing.is_some() && replicas::position() > position {
                        client.written = replicas::position();
                    }
                }
                if client.is_silent() {
                    client.drop_replies(before, &mut replies);
                    send(&mut output, &mut replies).await?;
                }
                answered
            }
            Err(error) => {
                send(&mut output, &mut replies).await?;
                if error.kind() == ErrorKind::InvalidData {
                    replies.extend(format!("-ERR Protocol error: {error}\r\n").into_bytes());
                }
                None
            }
        };
        blocking::serve_ready();
        if !is_plain {
            while let Some(migration) = client.migration.take() {
                send(&mut output, &mut replies).await?;
                Box::pin(migration.run(&mut replies)).await;
                let stopped = client.stopped.take();
                answered = match stopped {
                    Some(rest) => Box::pin(rest.resume(client, &mut replies)).await,
                    None => Some(()),
                };
                blocking::serve_ready();
            }
            drop(writing);
            if let Some(forwarding) = client.forwarding.take() {
                Box::pin(forwarding.run(&mut replies)).await;
            }
            if mem::take(&mut client.has_paused) {
                Box::pin(pause::wait_for_writes()).await;
            }
            if let Some(tasks) = client.killed.take() {
                Box::pin(clients::wait_for_end(tasks)).await;
            }
            if let Some(end) = client.last_reply.take() {
                replies.truncate(end);
                answered = None;
            }
            if let Some(place) = client.follower.take() {
                send(&mut output, &mut replies).await?;
                return Box::pin(replicas::feed(&place, client, &mut input, &mut output)).await;
            }
            if let Some(asked) = client.asked.take() {
                send(&mut output, &mut replies).await?;
                let feeding = valkey_feed::feed(asked, client, &mut input, &mut output);
                return Box::pin(feeding).await;
            }
            if let Some(wait) = client.wait.take() {
                client.listed.set(BLOCKED, true);
                Box::pin(wait.run(&mut input, &mut output, &mut replies)).await?;
                answered = answered.filter(|()| replies != ROLE_CHANGED.as_bytes());
                client.listed.set(BLOCKED, false);
            }
            if let Some(ending) = client.ending.take() {
                let _ = send(&mut output, &mut replies).await;
                client.listed.set(BLOCKED, true);
                Box::pin(ending.run(&mut replies)).await;
                client.listed.set(BLOCKED, false);
            }
            if let Some(saving) = client.saving.take() {
                send(&mut output, &mut replies).await?;
                Box::pin(saving.run(&mut replies)).await;
            }
            client.drop_replies(0, &mut replies);
        }
        if input.buffer().is_empty() {
            meter.end(&request, client);
        }
        request.clear();
        if request.capacity() > KEPT_ARGUMENTS {
            request.shrink_to(KEPT_ARGUMENTS);
        }
        if is_over_limit() {
            make_room().await;
        }
        if answered.is_none() {
            return close(client, &mut input, &mut output, &mut replies).await;
        }
        if is_plain && replies.len() < REPLIES_LIMIT {
            continue;
        }
        client.take_messages(REPLIES_LIMIT, &mut replies);
        let waiting = client.waiting.take();
        if waiting.is_some() {
            client.listed.set(BLOCKED, true);
        }
        if waiting.is_some() || replies.len() >= REPLIES_LIMIT {
            send(&mut output, &mut replies).await?;
        }
        if let Some(waiting) = waiting {
            Box::pin(waiting.wait(input.socket(), &mut replies)).await?;
            client.listed.set(BLOCKED, false);
            calls::note_late(meter.command(), &replies);
            meter.note(&request, client, replies.len(), false);
            let has_new_role = replies == ROLE_CHANGED.as_bytes();
            client.drop_replies(0, &mut replies);
            if has_new_role {
                return close(client, &mut input, &mut output, &mut replies).await;
            }
        }
        client.end_skip();
        client.listed.note_words(&[]);
    }
}

/// Returns false if messages came before any input.
async fn wait_for_input(input: &mut Reader<'_>, client: &Client) -> io::Result<bool> {
    let mut filled = pin!(input.fill_buf());
    poll_fn(|context| {
        if client.listed.is_offered() {
            return Poll::Ready(Ok(false));
        }
        filled.as_mut().poll(context).map_ok(|_| true)
    })
    .await
}

async fn close(
    client: &mut Client,
    input: &mut Reader<'_>,
    output: &mut Writer<'_>,
    replies: &mut Vec<u8>,
) -> Result<()> {
    client.leave();
    client.subscriptions = None;
    send(output, replies).await?;
    output.shutdown().await?;
    let _ = timeout(CLOSE_LIMIT, copy(input, &mut sink())).await;
    Ok(())
}

async fn send(output: &mut (impl AsyncWrite + Unpin), replies: &mut Vec<u8>) -> io::Result<()> {
    counts::add(SENT, replies.len() as u64);
    output.write_all(replies).await?;
    if replies.capacity() > REPLIES_LIMIT {
        *replies = Vec::new();
    } else {
        replies.clear();
    }
    Ok(())
}

async fn let_others_read() {
    let mut waited = ending::is_stopping();
    poll_fn(|context| {
        if mem::replace(&mut waited, true) {
            return Poll::Ready(());
        }
        context.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}

fn let_others_run(work: impl FnOnce()) {
    let runtime = Handle::try_current().map(|runtime| runtime.runtime_flavor());
    if runtime.is_ok_and(|flavor| flavor == RuntimeFlavor::MultiThread) {
        block_in_place(work);
    } else {
        work();
    }
}

fn read_buffered(buffer: &[u8], request: &mut Vec<Key>) -> Option<usize> {
    let mut rest = buffer;
    let count = buffered_number(&mut rest, b'*', i64::MIN..=COUNT_LIMIT)?;
    let most = rest.len() / LEAST_PART;
    request.reserve_exact(usize::try_from(count).map_or(0, |count| count.min(most)));
    for _ in 0..count {
        request.push(buffered_part(&mut rest)?.into());
    }
    Some(buffer.len() - rest.len())
}

fn is_script(name: &[u8]) -> bool {
    name.eq_ignore_ascii_case(b"EVALSHA")
}

fn buffered_key<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let count = buffered_number(rest, b'*', 2..=COUNT_LIMIT)?;
    let place = 1 + 2 * i64::from(is_script(buffered_part(rest)?));
    for _ in 1..place {
        buffered_part(rest)?;
    }
    let key = buffered_part(rest)?;
    for _ in place + 1..count {
        buffered_part(rest)?;
    }
    Some(key)
}

fn has_many(database: usize) -> bool {
    room::keys(database) >= FETCH_LEAST as isize
}

fn fetch_ahead(mut buffer: &[u8], database: usize) -> Option<usize> {
    if !has_many(database) {
        return Some(READ_TOGETHER);
    }
    let hashes = iter::from_fn(|| buffered_key(&mut buffer)).map(hash_key);
    let hashes: Vec<_> = hashes.take(FETCH_AHEAD).collect();
    let mut held = Locks::new(database);
    for hash in &hashes {
        held.touch_shard(*hash);
    }
    for hash in &hashes {
        held.try_shard(*hash);
    }
    let items = held.fetch(&hashes);
    items.iter().flatten().for_each(|item| item.touch_value());
    Some(hashes.len())
}

fn buffered_part<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let length = buffered_number(rest, b'$', 0..=i64::MAX)?;
    let (part, after) = rest.split_at_checked(usize::try_from(length).ok()?)?;
    *rest = after.strip_prefix(b"\r\n")?;
    Some(part)
}

#[inline(always)]
fn buffered_number(rest: &mut &[u8], kind: u8, allowed: RangeInclusive<i64>) -> Option<i64> {
    let line = rest.strip_prefix(&[kind])?;
    let (number, after) = match line {
        [ones @ b'1'..=b'9', b'\r', b'\n', after @ ..] => (ones - b'0', after),
        [
            tens @ b'1'..=b'9',
            ones @ b'0'..=b'9',
            b'\r',
            b'\n',
            after @ ..,
        ] => ((tens - b'0') * 10 + ones - b'0', after),
        _ => return buffered_long_number(rest, line, allowed),
    };
    *rest = after;
    Some(i64::from(number)).filter(|number| allowed.contains(number))
}

fn buffered_long_number<'a>(
    rest: &mut &'a [u8],
    line: &'a [u8],
    allowed: RangeInclusive<i64>,
) -> Option<i64> {
    let end = line.iter().position(|byte| *byte == b'\r')?;
    let (digits, after) = line.split_at(end);
    *rest = after.strip_prefix(b"\r\n")?;
    parse_number(digits, allowed)
}

async fn read_request(
    input: Take<impl AsyncBufRead + Unpin>,
    logged_in: bool,
) -> io::Result<Vec<Key>> {
    let (request, _) = read_measured(input, logged_in, None).await?;
    Ok(request)
}

async fn read_measured(
    mut input: Take<impl AsyncBufRead + Unpin>,
    logged_in: bool,
    queued: Option<usize>,
) -> io::Result<(Vec<Key>, Option<usize>)> {
    if input.fill_buf().await?.first() != Some(&b'*') {
        let line = read_until(&mut input, b'\n', "too big inline request").await?;
        if line.contains(&0) {
            return Err(protocol_error("embedded NUL byte in inline request"));
        }
        let words = split_words(&line);
        let words = words.ok_or_else(|| protocol_error("unbalanced quotes in request"))?;
        return Ok((words, Some(line.len() + 1)));
    }
    let line = read_line(&mut input, "too big mbulk count string").await?;
    let count = parse_number(&line[1..], i64::MIN..=COUNT_LIMIT)
        .ok_or_else(|| protocol_error("invalid multibulk length"))?;
    if !logged_in && count > COUNT_LIMIT_BEFORE_LOGIN {
        return Err(protocol_error("unauthenticated multibulk length"));
    }
    let mut full = Vec::new();
    let mut last = Vec::new();
    for _ in 0..count {
        let part = read_part(&mut input, logged_in, queued).await?;
        if last.len() == LIST_PIECE {
            full.push(mem::take(&mut last));
        }
        last.push(part);
    }
    if full.is_empty() {
        return Ok((last, None));
    }
    let mut request = Vec::with_capacity(full.len() * LIST_PIECE + last.len());
    for piece in full {
        request.extend(piece);
    }
    request.extend(last);
    Ok((request, None))
}

async fn read_part(
    input: &mut Take<impl AsyncBufRead + Unpin>,
    logged_in: bool,
    queued: Option<usize>,
) -> io::Result<Key> {
    let buffer = input.fill_buf().await?;
    let mut rest = buffer;
    if logged_in && let Some(part) = buffered_part(&mut rest) {
        let (part, length) = (part.into(), buffer.len() - rest.len());
        input.consume(length);
        input.set_limit(input.limit().saturating_sub(ARGUMENT_MEMORY));
        return Ok(part);
    }
    let line = read_line(input, "too big bulk count string").await?;
    let length = line.strip_prefix(b"$").ok_or_else(|| {
        let first = line.first().filter(|byte| **byte != b'\n');
        let first = char::from(*first.unwrap_or(&b' '));
        protocol_error(&format!("expected '$', got '{first}'"))
    })?;
    let longest = queued.map_or(i64::MAX, |_| limits::longest_text());
    let length =
        parse_number(length, 0..=longest).ok_or_else(|| protocol_error("invalid bulk length"))?;
    if !logged_in && length > LENGTH_LIMIT_BEFORE_LOGIN {
        return Err(protocol_error("unauthenticated bulk length"));
    }
    input.set_limit(input.limit().saturating_sub(ARGUMENT_MEMORY));
    let length = usize::try_from(length).map_err(io::Error::other)?;
    let mut part = Vec::with_capacity(length.min(PIECE * 4));
    while part.len() < length {
        let start = part.len();
        let most = limits::most_unread(queued);
        limits::check_unread(start, most)?;
        part.resize(length.min(start + PIECE).min(most + 1), 0);
        input.read_exact(&mut part[start..]).await?;
    }
    limits::check_unread(length + 2, limits::most_unread(queued))?;
    let part = part.into();
    read_end(input, *b"\r\n").await?;
    Ok(part)
}

async fn read_line(input: &mut (impl AsyncBufRead + Unpin), too_long: &str) -> io::Result<Vec<u8>> {
    let line = read_until(input, b'\r', too_long).await?;
    read_end(input, *b"\n").await?;
    Ok(line)
}

async fn read_until(
    input: &mut (impl AsyncBufRead + Unpin),
    end: u8,
    too_long: &str,
) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    let mut input = input.take(LINE_LIMIT + 1);
    input.read_until(end, &mut line).await?;
    if line.pop_if(|last| *last == end).is_some() {
        Ok(line)
    } else if input.limit() == 0 {
        Err(protocol_error(too_long))
    } else {
        Err(ErrorKind::UnexpectedEof.into())
    }
}

async fn read_end<const LENGTH: usize>(
    input: &mut (impl AsyncBufRead + Unpin),
    expected: [u8; LENGTH],
) -> io::Result<()> {
    let mut end = [0; LENGTH];
    input.read_exact(&mut end).await?;
    if end != expected {
        return Err(protocol_error("invalid CRLF in request"));
    }
    Ok(())
}

fn protocol_error(text: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, text)
}

fn parse_number(digits: &[u8], allowed: RangeInclusive<i64>) -> Option<i64> {
    let (sign, rest) = match digits {
        [b'-', rest @ ..] => (-1, rest),
        _ => (1, digits),
    };
    let padded = digits.len() > 1 && rest.first() == Some(&b'0');
    if rest.is_empty() || padded {
        return None;
    }
    let number = rest.iter().try_fold(0_i64, |number, byte| {
        let digit = i64::from(byte.wrapping_sub(b'0'));
        let number = number.checked_mul(10).filter(|_| digit < 10)?;
        number.checked_add(sign * digit)
    })?;
    allowed.contains(&number).then_some(number)
}

fn split_words(line: &[u8]) -> Option<Vec<Key>> {
    let mut words = Vec::new();
    let mut word = None::<Vec<u8>>;
    let mut quote = None;
    let mut rest = line.strip_suffix(b"\r").unwrap_or(line);
    while let Some((&byte, after)) = rest.split_first() {
        rest = after;
        match (quote, byte) {
            (Some(open), _) if open == byte => quote = None,
            (Some(open), b'\\') => {
                let (byte, after) = read_escape(open, rest).unwrap_or((byte, rest));
                word.get_or_insert_default().push(byte);
                rest = after;
            }
            (None, b'\'' | b'"') => {
                quote = Some(byte);
                word.get_or_insert_default();
            }
            (None, _) if byte.is_ascii_whitespace() => words.extend(word.take().map(Key::from)),
            _ => word.get_or_insert_default().push(byte),
        }
    }
    words.extend(word.map(Key::from));
    quote.is_none().then_some(words)
}

fn read_escape(quote: u8, text: &[u8]) -> Option<(u8, &[u8])> {
    let (&escaped, rest) = text.split_first()?;
    if rest.is_empty() || (quote == b'\'' && escaped != b'\'') {
        return None;
    }
    let byte = match escaped {
        b'n' => b'\n',
        b'r' => b'\r',
        b't' => b'\t',
        b'a' => 7,
        b'b' => 8,
        b'x' => return Some(read_hexadecimal(rest).unwrap_or((escaped, rest))),
        _ => escaped,
    };
    Some((byte, rest))
}

fn read_hexadecimal(text: &[u8]) -> Option<(u8, &[u8])> {
    let (digits, rest) = text.split_at_checked(2)?;
    let digits = str::from_utf8(digits).ok()?;
    let byte = u8::from_str_radix(digits, 16).ok()?;
    (!digits.starts_with('+')).then_some((byte, rest))
}

fn check_request(
    name: &[u8],
    request: &[Key],
    [is_asking, is_queued]: [bool; 2],
    client: &Client,
    held: &mut Locks,
) -> Option<Option<String>> {
    if !cluster::is_on() || is_queued && name == b"WATCH" {
        return Some(None);
    }
    let Some(keys) = commands::find_valid_keys(name, request) else {
        return Some(None);
    };
    let checked = cluster::check_keys(
        name,
        &keys.collect::<Vec<_>>(),
        [is_asking, is_queued],
        client,
        commands::is_write(name) || scripts::is_write(name, request),
        held,
    );
    Some(checked?.err())
}

fn find_redirect(
    client: &Client,
    changes_data: impl FnOnce() -> bool,
    reads_data: impl FnOnce() -> bool,
) -> Option<String> {
    if !client.listed.can_redirect() || !replicas::is_following() {
        return None;
    }
    let is_sent = match client.is_reading {
        true => !cluster::is_on() && changes_data(),
        false => changes_data() || reads_data(),
    };
    is_sent.then(replicas::find_redirect).flatten()
}

fn redirect_request(name: &[u8], request: &[Key], client: &Client) -> Option<String> {
    let changes_data =
        || commands::is_valid_write(name, request) || scripts::is_write(name, request);
    let reads_data = || commands::is_valid_read(name, request);
    let redirect = find_redirect(client, changes_data, reads_data)?;
    let mut keys = commands::find_valid_keys(name, request)
        .into_iter()
        .flatten();
    (!cluster::is_on() || keys.next().is_none()).then_some(redirect)
}

fn is_redirected(request: &[Key], client: &Client) -> bool {
    let (name, length) = read_name(&request[0]);
    redirect_request(&name[..length], request, client).is_some()
}

#[inline(always)]
fn is_usual() -> bool {
    !cluster::is_holding(b"")
        && !replicas::are_noted()
        && !replicas::is_following()
        && !scripts::is_busy()
        && !pause::is_on()
        && !importing::is_on()
        && !events::is_on()
}

fn pass_on(name: &[u8], channel: &[u8], text: &[u8], held: &mut Locks) {
    if cluster::is_on() {
        cluster::publish(name, channel, text);
    } else if replicas::are_all_of_valkey() {
        held.note(&[name, channel, text]);
        held.let_go();
    } else {
        replicas::publish(name, channel, text);
    }
}

fn read_name(first: &[u8]) -> ([u8; NAME_LIMIT], usize) {
    let length = first.len().min(NAME_LIMIT);
    let mut name = [0; NAME_LIMIT];
    name[..length].copy_from_slice(&first[..length]);
    name[..length].make_ascii_uppercase();
    (name, length)
}

fn answer_plain(
    request: &mut [Key],
    client: &mut Client,
    replies: &mut Vec<u8>,
) -> Option<Option<()>> {
    let (name, length) = read_name(&request[0]);
    let name = &name[..length];
    let mut held = Locks::new(client.database);
    if cluster::is_on() {
        cluster::lock_open(name, request, &mut held)?;
    }
    Some(run_command(name, request, client, &mut held, replies))
}

async fn answer(
    request: &mut Vec<Key>,
    logged_in: &mut bool,
    transaction: &mut Option<Transaction>,
    watching: &mut Watching,
    client: &mut Client,
    output: &mut (impl AsyncWrite + Unpin),
    replies: &mut Vec<u8>,
) -> Option<()> {
    let (name, length) = read_name(request.first()?);
    let name = &name[..length];
    let asks_next = name == b"ASKING" && transaction.is_none();
    client.has_asked = mem::replace(&mut client.is_asking, asks_next);
    if !*logged_in {
        if let Err(error) = check_before_login(name, request, client) {
            client.is_refused = !matches!(name, b"AUTH" | b"HELLO");
            replies.extend(error);
            return Some(());
        }
        *logged_in = name != b"QUIT";
    }
    client.follow_users();
    let open = transaction.as_ref();
    let context = open.map_or(refusals::AT_TOP, |_| refusals::IN_MULTI);
    let is_exec = name == b"EXEC" && open.is_some();
    let open = open.filter(|_| !is_exec);
    let database = open.map_or(client.database, |open| open.database);
    if let Some(error) = rights::refuse(client, name, request, (database, context)) {
        client.is_refused = true;
        if is_exec {
            *transaction = None;
            watching.end(&mut Locks::default())?;
            replies.extend(b"-EXECABORT Transaction discarded because of: ");
            replies.extend(&error[1..]);
            return Some(());
        }
        if let Some(open) = transaction {
            open.failed = true;
        }
        replies.extend(error);
        return Some(());
    }
    if replicas::is_following()
        && let Some(redirect) = redirect_request(name, request, client)
    {
        if let Some(open) = transaction {
            open.failed = true;
        }
        client.is_refused = true;
        replies.extend(redirect.as_bytes());
        return Some(());
    }
    if client.only_listens()
        && commands::is_refused_to_listeners(name, request)
        && !is_refused(name, request)
    {
        client.is_refused = true;
        let mut held = Locks::new(client.database);
        let error = check_request(name, request, [false; 2], client, &mut held)?;
        match error.filter(|error| error != cluster::HELD_BACK) {
            Some(error) => replies.extend(error.as_bytes()),
            None => channels::refuse(name, request, replies),
        }
        return Some(());
    }
    let may_change = || {
        commands::is_valid_write(name, request)
            || name == b"EXEC"
            || scripts::may_change(name, request)
    };
    if cluster::is_holding(name) {
        cluster::wait_to_write(name, may_change()).await;
    }
    if name == b"EXEC" && scripts::is_busy() && transaction.take().is_some() {
        watching.end(&mut Locks::default());
        scripts::REFUSED.set(false);
        replies.extend(b"-EXECABORT Transaction discarded because of: ");
        replies.extend(&scripts::busy_reply().as_bytes()[1..]);
        return Some(());
    }
    if scripts::is_refused(name, request) {
        if let Some(open) = transaction {
            open.failed = true;
        }
        client.is_refused = true;
        replies.extend(scripts::busy_reply().as_bytes());
        return Some(());
    }
    if name == b"EXEC" {
        counts::add(COMMANDS, 1);
        match transaction.take() {
            None => replies.extend(b"-ERR EXEC without MULTI\r\n"),
            Some(open) if open.failed => {
                watching.end(&mut Locks::default())?;
                replies.extend(DISCARDED.as_bytes())
            }
            Some(open) => {
                Box::pin(open.run(&request[1..], watching, client, replies)).await?;
            }
        }
        return Some(());
    }
    if name == b"DISCARD" && request.len() == 1 && transaction.take().is_some() {
        counts::add(COMMANDS, 1);
        watching.end(&mut Locks::default())?;
        replies.extend(b"+OK\r\n");
        return Some(());
    }
    if name == b"RESET" && request.len() == 1 {
        counts::add(COMMANDS, 1);
        *logged_in = !users::needs_login();
        client.set_user(users::find_default());
        client.is_monitor = false;
        client.listed.set(MONITOR, false);
        client.listed.note_subscriptions([0; 3]);
        *transaction = None;
        watching.end(&mut Locks::default())?;
        client.subscriptions = None;
        client.is_reading = false;
        client.listed.set(READING, false);
        client.leaves_idle_time = false;
        client.listed.set(EXEMPT, false);
        tracking::stop(client);
        importing::set_source(client, false);
        client.reset_replying();
        client.change(2, Some(&Key::default()));
        client.select(0);
        replies.extend(b"+RESET\r\n");
        return Some(());
    }
    if name == b"HOTKEEP.FOLLOW"
        && let [_, place @ ..] = &**request
        && (1..=2).contains(&place.len())
    {
        return replicas::accept(place, client, replies);
    }
    if name == b"REPLCONF" && transaction.is_none() {
        valkey_feed::announce(request, client, replies);
        return Some(());
    }
    if transaction.is_none() && valkey_feed::is_asking(name) {
        if replicas::has_whole(replies)? {
            valkey_feed::ask(name, request, client, replies);
        }
        return Some(());
    }
    if name == b"MGET"
        && request.len() > 1
        && transaction.is_none()
        && !cluster::is_on()
        && !client.leaves_idle_time
        && !client.is_silent()
        && client.tracker.is_none()
        && !events::is_on()
        && !replicas::are_all_of_valkey()
    {
        counts::add(COMMANDS, 1);
        let mut is_sent = false;
        write_integer(b'*', request.len() as i64 - 1, replies);
        let mut keys = &request[1..];
        while !keys.is_empty() {
            let count = get_together(keys, client, replies);
            scripts::REFUSED.set(scripts::REFUSED.get() & !is_sent);
            let count = count?;
            keys = &keys[count..];
            if replies.len() >= REPLIES_LIMIT {
                is_sent = true;
                client.is_sent = true;
                send(output, replies).await.ok()?;
            }
        }
        return Some(());
    }
    let is_asking = transaction.as_ref().is_some_and(|open| open.is_asking);
    let is_asking = is_asking || client.has_asked || name == b"RESTORE-ASKING";
    let mut is_held = false;
    let (error, mut held) = loop {
        if is_held {
            sleep(cluster::HOLD_PAUSE).await;
        }
        if cluster::is_holding(name) {
            cluster::wait_to_write(name, may_change()).await;
        }
        let mut held = Locks::new(client.database);
        if transaction.is_none() {
            scripts::lock_ahead(name, request, &mut held)?;
        }
        let how = [is_asking, transaction.is_some()];
        let error = check_request(name, request, how, client, &mut held)?;
        is_held = transaction.is_none() && migrate::holds(name, request, &held);
        let is_late = is_held || cluster::is_holding(name) && may_change();
        if !is_late && error.as_deref() != Some(cluster::HELD_BACK) {
            break (error, held);
        }
    };
    if transaction.is_none()
        && let Some(forwarding) = forwarding::prepare(name, request, error.as_deref(), client)
    {
        client.forwarding = Some(forwarding);
        return Some(());
    }
    let full = is_refused(name, request).then(|| OUT_OF_MEMORY.into());
    if let Some(error) = error.or(full) {
        if let Some(open) = transaction {
            open.failed = true;
        }
        client.is_refused = true;
        replies.extend(error.as_bytes());
        return Some(());
    }
    let is_write = || commands::is_valid_write(name, request) || scripts::is_write(name, request);
    let is_ping = |refusal| refusal == saving::NOT_KEPT && name == b"PING";
    let may_refuse = replicas::is_following() || replicas::are_noted();
    let refusal = may_refuse.then(replicas::find_refusal).flatten();
    let refusal = refusal.filter(|refusal| is_write() || is_ping(*refusal));
    if let Some(refusal) = refusal.or_else(|| replicas::find_stale_refusal(name, request)) {
        if let Some(open) = transaction {
            open.failed = true;
        }
        client.is_refused = true;
        let redirect = redirect_request(name, request, client);
        replies.extend(redirect.as_deref().unwrap_or(refusal).as_bytes());
        return Some(());
    }
    if let Some(open) = transaction {
        if let Some(shards) = commands::find_shards(name, request) {
            let most = limits::most_unread(Some(open.memory() as usize));
            limits::check_unread(measures::find_size(request), most).ok()?;
            open.add(name, request, shards)?;
            replies.extend(QUEUED);
            return Some(());
        }
        open.failed = true;
        client.is_refused = true;
        if valkey_feed::is_asking(name) {
            replies.extend(b"-ERR Command '");
            replies.extend(name.to_ascii_lowercase());
            replies.extend(b"' not allowed inside a transaction\r\n");
            return Some(());
        }
        if [&b"SAVE"[..], b"SHUTDOWN"].contains(&name) || clients::is_reply(name, request) {
            replies.extend(b"-ERR Command '");
            replies.extend(commands::show_name(name, request));
            replies.extend(b"' not allowed inside a transaction\r\n");
            return Some(());
        }
    } else if name == b"MULTI" && request.len() == 1 {
        counts::add(COMMANDS, 1);
        let mut open = Transaction::new(client.database);
        open.is_asking = is_asking;
        *transaction = Some(open);
        replies.extend(b"+OK\r\n");
        return Some(());
    } else if name == b"WATCH" && request.len() > 1 {
        drop(held);
        counts::add(COMMANDS, 1);
        watching.add(client.database, &mut request[1..])?;
        replies.extend(b"+OK\r\n");
        return Some(());
    } else if name == b"UNWATCH" && request.len() == 1 {
        watching.end(&mut Locks::default())?;
    }
    if name.ends_with(b"UNSUBSCRIBE") {
        let mut confirmed = Vec::new();
        run(name, request, client, &mut held, &mut confirmed)?;
        client.take_messages(usize::MAX, replies);
        replies.extend(confirmed);
        return Some(());
    }
    run(name, request, client, &mut held, replies)
}

fn run(
    name: &[u8],
    request: &mut [Key],
    client: &mut Client,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    tracking::note_read(name, request, client);
    if client.leaves_idle_time && name != b"TOUCH" && !commands::is_script(name) {
        return keys::run_unnoticed(name, request, client, held, replies);
    }
    run_noted(name, request, client, held, replies)
}

fn run_noted(
    name: &[u8],
    request: &mut [Key],
    client: &mut Client,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    if replicas::are_there() || backlog::is_on() || events::is_on() {
        return run_told(name, request, client, held, replies);
    }
    run_command(name, request, client, held, replies)
}

#[inline(never)]
fn run_told(
    name: &[u8],
    request: &mut [Key],
    client: &mut Client,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let start = replies.len();
    let command = parts::Command::read(name, request, held);
    let repeated = Repeated::read(name, request, held);
    let deleted = Deleted::read(name, request, held);
    let texts = Texts::read(name, request, held);
    let holds_ended = valkey_words::hold_ended(name, request, held).is_some();
    let watch = events::Watch::start(name, request, held);
    let done = run_command(name, request, client, held, replies);
    watch.into_iter().for_each(events::Watch::end);
    command.and_then(|command| command.note(name, held, &replies[start..]));
    repeated.and_then(|repeated| repeated.note(held));
    deleted.and_then(|deleted| deleted.note(held));
    texts.and_then(|texts| texts.note(held));
    held.is_noted_later &= !holds_ended;
    done
}

fn run_command(
    name: &[u8],
    request: &mut [Key],
    client: &mut Client,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let protocol = &client.protocol;
    if let (b"GET", [_, key]) = (name, &*request) {
        counts::add(COMMANDS, 1);
        return get(name, key, *protocol, held, replies);
    }
    if let (b"PING", [_]) = (name, &*request)
        && !client.only_listens()
    {
        counts::add(COMMANDS, 1);
        replies.extend(b"+PONG\r\n");
        return Some(());
    }
    if let Some(error) = rights::refuse_sort(client, name, request, held.database) {
        replies.extend(error.as_bytes());
        return Some(());
    }
    let found = commands::find(name);
    let is_run = |(_, lengths, _): &commands::Command| lengths.contains(&request.len());
    counts::add(COMMANDS, u64::from(found.as_ref().is_some_and(is_run)));
    let kind = found.map(|(kind, ..)| kind);
    if matches!(kind, Some(Hashes | Streams | Blocking)) {
        counts::note_lookups(name, request, held)?;
    }
    match kind {
        Some(Strings) => return strings::run(name, request, *protocol, held, replies),
        Some(Hashes) => return hashes::run(name, request, *protocol, held, replies),
        Some(Lists) => return lists::run(name, request, *protocol, held, replies),
        Some(Sets) => return sets::run(name, request, *protocol, held, replies),
        Some(SortedSets) => return sorted_set::run(name, request, *protocol, held, replies),
        Some(Streams) => return streams::run(name, request, *protocol, held, replies),
        Some(Places) => return geo::run(name, request, *protocol, held, replies),
        Some(Nearby) => return geo_search::run(name, request, *protocol, held, replies),
        Some(Operating) => return operating::run(name, request, client, held, replies),
        Some(Server) if name == b"ACL" && !commands::is_help(name, request) => {
            return acl::run(request, client, replies);
        }
        Some(Server) => {
            if name.starts_with(b"READ") {
                client.is_reading = name == b"READONLY";
                client.listed.set(READING, client.is_reading);
            }
            let is_v6 = client.listed.is_v6();
            return server::run(name, request, *protocol, is_v6, held, replies);
        }
        Some(Scripts) => return scripts::run(name, request, client, held, replies),
        Some(Blocking) => return blocking::run(name, request, client, held, replies),
        _ => {}
    }
    match (name, &mut *request) {
        (b"POST" | b"HOST:", _) => return None,
        (b"PING", [_] | [_, _]) if client.only_listens() => {
            let text = request.get(1).map_or(&b""[..], |text| text);
            bulks('*', 2, [b"pong", text].iter(), replies)?
        }
        (b"SSUBSCRIBE", [_, _, ..]) if held.in_multi => {
            replies.extend(b"-ERR SSUBSCRIBE isn't allowed for a DENY BLOCKING client\r\n")
        }
        (b"SUBSCRIBE" | b"PSUBSCRIBE" | b"SSUBSCRIBE", [_, names @ ..]) if !names.is_empty() => {
            channels::change(name, names, client, replies)?
        }
        (b"UNSUBSCRIBE" | b"PUNSUBSCRIBE" | b"SUNSUBSCRIBE", [_, names @ ..]) => {
            channels::change(name, names, client, replies)?
        }
        (b"PUBLISH", [_, channel, text]) => {
            pass_on(name, channel, text, held);
            channels::publish(channel, text, replies)?
        }
        (b"SPUBLISH", [_, channel, text]) => {
            pass_on(name, channel, text, held);
            channels::publish_sharded(channel, text, replies)?
        }
        (b"PING" | b"ECHO", [_, message]) => bulk(message, replies)?,
        (b"INFO", [_, sections @ ..]) => info::show(sections, held.is_free(), *protocol, replies)?,
        (b"REPLICAOF" | b"SLAVEOF", [_, host, port]) => replicas::follow(host, port, replies),
        (b"FAILOVER", [_, words @ ..]) => failover::run(words, replies),
        (b"ROLE", [_]) => replicas::describe_role(replies)?,
        (b"WAIT", [_, count, time]) => replicas::wait(count, time, client, held, replies)?,
        (parts::PART_OF_GROUP, [_, key, group, part, taken @ ..])
            if client.listed.has(clients::PRIMARY) =>
        {
            stream_groups::add_part([key, group, part], taken, held)?
        }
        (b"QUIT", _) => {
            replies.extend(b"+OK\r\n");
            return None;
        }
        (b"HELLO", [_]) => replies.extend(describe_server(client)),
        (b"HELLO", [_, version, options @ ..]) => {
            match read_hello(version, options, client, find_context(held)) {
                Ok((version, user, name)) => {
                    user.into_iter().for_each(|user| client.set_user(user));
                    client.change(version, name);
                    replies.extend(describe_server(client));
                }
                Err(error) => replies.extend(error),
            }
        }
        (b"AUTH", [_, login @ ..]) => {
            let user = refusals::log_in(client, "AUTH", login, find_context(held));
            let user = user.map(|user| client.set_user(user));
            replies.extend(user.err().unwrap_or("+OK\r\n").as_bytes());
        }
        (b"SELECT", [_, number]) => match select(number) {
            Ok(database) => {
                client.select(database);
                held.database = database;
                replies.extend(b"+OK\r\n");
            }
            Err(error) => replies.extend(error.as_bytes()),
        },
        (b"CLIENT", [_, _, ..]) => clients::run(request, client, replies)?,
        (b"MULTI", [_]) => {
            replies.extend(b"-ERR Command 'multi' not allowed inside a transaction\r\n");
        }
        (b"WATCH", [_, _, ..]) => {
            replies.extend(b"-ERR Command 'watch' not allowed inside a transaction\r\n");
        }
        (b"UNWATCH", [_]) => replies.extend(b"+OK\r\n"),
        (b"DISCARD", [_]) => replies.extend(b"-ERR DISCARD without MULTI\r\n"),
        (b"EXISTS" | b"TOUCH", [_, _, ..]) => {
            let found = count_present(&request[1..], name == b"TOUCH", held)?;
            write_integer(b':', found as i64, replies);
        }
        (b"SCAN", [_, cursor, options @ ..]) => scan::keys(cursor, options, held, replies)?,
        (b"CLUSTERSCAN", [_, cursor, options @ ..]) if cluster::is_on() => {
            scan::cluster_keys(cursor, options, held, replies)?
        }
        (b"CLUSTERSCAN", [_, _, ..]) => replies.extend(cluster::DISABLED.as_bytes()),
        (b"DEL" | b"UNLINK", [_, _, ..]) => {
            let is_later = name == b"UNLINK" || cluster::DELETES_LATER.is_on();
            let deleted = delete(&request[1..], is_later, held)?;
            write_integer(b':', deleted as i64, replies);
        }
        (b"TYPE", [_, key]) => {
            let shard = lock_shard(hash_key(key), held)?;
            let kind = counts::found(shard.look_at(key)).map_or("none", |item| item.value().kind());
            write!(replies, "+{kind}\r\n").ok()?;
        }
        (b"PERSIST", [_, key]) => {
            let hash = hash_key(key);
            let mut shard = lock_shard(hash, held)?;
            let item = shard.get(hash, key);
            let expires = item.is_some_and(|item| item.expiry() != NEVER);
            let changed = expires && shard.expire(hash, key, NEVER);
            write!(replies, ":{}\r\n", i32::from(changed)).ok()?;
        }
        (b"EXPIRE" | b"PEXPIRE" | b"EXPIREAT" | b"PEXPIREAT", [_, _, _, options @ ..])
            if let Some(option) = keys::find_unknown(options) =>
        {
            keys::refuse_option(option, replies)?
        }
        (b"EXPIRE" | b"PEXPIRE" | b"EXPIREAT" | b"PEXPIREAT", [_, _, _, options @ ..])
            if let Some(error) = keys::find_conflict(options) =>
        {
            replies.extend(error.as_bytes())
        }
        (b"EXPIRE" | b"PEXPIRE", [_, key, time, options @ ..]) => {
            let now = now();
            match read_new_expiry(name, time, now) {
                Ok(expiry) => keys::expire_since(key, expiry, now, options, held, replies)?,
                Err(error) => replies.extend(error.into_bytes()),
            }
        }
        (b"TTL" | b"PTTL", [_, key]) => {
            let shard = lock_shard(hash_key(key), held)?;
            let left = match counts::found(shard.look_at(key)).map(Item::expiry) {
                Some(NEVER) => -1,
                Some(expiry) if name == b"PTTL" => (expiry - now()).max(0),
                Some(expiry) => (expiry - now()).max(0).saturating_add(500) / 1000,
                None => -2,
            };
            replies.extend(format!(":{left}\r\n").into_bytes());
        }
        (b"EXPIREAT" | b"PEXPIREAT", [_, key, time, options @ ..]) => {
            keys::expire_at(name, key, time, options, held, replies)?
        }
        (b"EXPIRETIME" | b"PEXPIRETIME", [_, key]) => keys::expiry_time(name, key, held, replies)?,
        (b"RENAME" | b"RENAMENX", [_, from, to]) => {
            keys::rename(from, to, name == b"RENAMENX", held, replies)?
        }
        (b"COPY", [_, from, to, options @ ..]) => keys::copy(from, to, options, held, replies)?,
        (b"MOVE", [_, key, number, options @ ..]) => {
            keys::change_database(key, number, options, held, replies)?
        }
        (b"DUMP", [_, key]) => migrate::dump(key, *protocol, held, replies)?,
        (b"RESTORE" | b"RESTORE-ASKING", [_, key, time, bytes, options @ ..]) => {
            migrate::restore(key, [time, bytes], options, held, replies)?
        }
        (b"MIGRATE", words) if words.len() > 5 => match migrate::read(words) {
            Ok(options) if held.in_script => {
                options.start(held.database).run_in_script(held, replies)?
            }
            Ok(options) => client.migration = Some(Box::new(options.start(held.database))),
            Err(error) => replies.extend(error.as_bytes()),
        },
        (b"SWAPDB", [_, first, second]) => keys::swap(first, second, held, replies)?,
        (b"KEYS", [_, pattern]) => keys::find(pattern, held, replies)?,
        (b"SORT" | b"SORT_RO", [_, key, words @ ..]) => {
            sort::run(name, key, words, *protocol, held, replies)?
        }
        (b"DBSIZE", [_]) => keys::count(held, replies)?,
        (b"RANDOMKEY", [_]) => keys::choose(*protocol, held, replies)?,
        (b"FLUSHALL" | b"FLUSHDB", [_, options @ ..]) => {
            keys::remove_all(name, options, held, replies)?;
            if name == b"FLUSHALL" && options.iter().all(keys::is_mode) && options.len() < 2 {
                saving::save_emptied(held);
            }
        }
        _ if kind.is_some() => wrong_number(name, replies),
        _ => replies.extend(unknown_command(&request[0], &request[1..])),
    }
    Some(())
}

fn mode() -> &'static str {
    ["standalone", "cluster"][usize::from(cluster::is_on())]
}

fn show_text(text: &str, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    if protocol == 3 {
        let text = format!("txt:{text}");
        replies.extend(format!("={}\r\n{text}\r\n", text.len()).into_bytes());
    } else {
        bulk(text.as_bytes(), replies)?;
    }
    Some(())
}

fn count_present(keys: &[Key], marks: bool, held: &mut Locks) -> Option<usize> {
    let found = match keys {
        [key] => usize::from(is_there(hash_key(key), key, marks, held)?),
        _ => count_at_once(keys, marks, held)?,
    };
    counts::add(counts::HITS, found as u64);
    counts::add(counts::MISSES, (keys.len() - found) as u64);
    Some(found)
}

fn count_at_once(keys: &[Key], marks: bool, held: &mut Locks) -> Option<usize> {
    if held.is_free()
        && (keys.len() > FETCH_TOGETHER || !has_many(held.database))
        && let Some(found) = count_in_groups(keys, marks, held)?
    {
        return Some(found);
    }
    let hashes = lock_all(keys.iter(), held)?;
    let frozen = scripts::freeze_time();
    let mut found = 0;
    for (hashes, keys) in in_groups(&hashes, keys) {
        found += count_held(hashes, keys, marks, held)?;
    }
    drop(frozen);
    Some(found)
}

fn count_in_groups(keys: &[Key], marks: bool, held: &mut Locks) -> Option<Option<usize>> {
    let hashes: Vec<_> = keys.iter().map(|key| hash_key(key)).collect();
    let before = count_moves(&hashes);
    let locks_together = has_many(held.database);
    let frozen = scripts::freeze_time();
    let mut found = 0;
    for (hashes, keys) in in_groups(&hashes, keys) {
        if locks_together {
            keys::lock(hashes.iter().map(|hash| find_shard(*hash)), held)?;
        }
        found += count_held(hashes, keys, marks, held)?;
        held.finish();
    }
    drop(frozen);
    Some((count_moves(&hashes) == before).then_some(found))
}

fn count_moves(hashes: &[u64]) -> u64 {
    let moves = hashes.iter().map(|hash| &MOVES[find_shard(*hash)]);
    moves.map(|moves| moves.load(Relaxed)).sum()
}

fn count_held(hashes: &[u64], keys: &[Key], marks: bool, held: &mut Locks) -> Option<usize> {
    held.fetch(hashes);
    let mut found = 0;
    for (hash, key) in hashes.iter().zip(keys) {
        found += usize::from(is_there(*hash, key, marks, held)?);
    }
    Some(found)
}

fn is_there(hash: u64, key: &[u8], marks: bool, held: &mut Locks) -> Option<bool> {
    let shard = lock_shard(hash, held)?;
    let position = shard.find(hash, key);
    let item = position.and_then(|position| shard.unexpired_at(position));
    if marks {
        item.map(Item::mark_used);
    }
    Some(item.is_some())
}

fn in_groups<'a, T>(
    hashes: &'a [u64],
    keys: &'a [T],
) -> impl Iterator<Item = (&'a [u64], &'a [T])> {
    let keys = keys.chunks(FETCH_TOGETHER);
    hashes.chunks(FETCH_TOGETHER).zip(keys)
}

fn get(
    name: &[u8],
    key: &[u8],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    get_hashed(name, hash_key(key), key, protocol, held, replies)
}

fn get_hashed(
    name: &[u8],
    hash: u64,
    key: &[u8],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let shard = lock_shard(hash, held)?;
    match counts::found(shard.get(hash, key)).map(Item::value) {
        Some(View::Text(text)) => bulk(text, replies)?,
        Some(View::Group(_)) if name == b"GET" => replies.extend(WRONG_TYPE.as_bytes()),
        _ => missing(protocol, replies),
    }
    Some(())
}

fn get_all(keys: &[Key], protocol: i64, held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let hashes: Vec<_> = keys.iter().map(|key| hash_key(key)).collect();
    for (hashes, keys) in in_groups(&hashes, keys) {
        let items = held.fetch(hashes);
        items.iter().flatten().for_each(|item| item.touch_value());
        for (hash, key) in hashes.iter().zip(keys) {
            get_hashed(b"MGET", *hash, key, protocol, held, replies)?;
        }
    }
    Some(())
}

fn hash_all(keys: &[Key], is_whole: bool, held: &mut Locks) -> Option<Vec<u64>> {
    if keys.len() > 1 && (is_whole || has_many(held.database)) {
        return lock_all(keys.iter(), held);
    }
    Some(keys.iter().map(|key| hash_key(key)).collect())
}

fn get_together(keys: &[Key], client: &Client, replies: &mut Vec<u8>) -> Option<usize> {
    let mut held = Locks::new(client.database);
    let is_whole = replicas::is_following() || scripts::WERE_RUN.load(Relaxed);
    let most = [FETCH_TOGETHER, READ_TOGETHER][usize::from(is_whole)];
    let keys = &keys[..keys.len().min(most)];
    let hashes = hash_all(keys, is_whole, &mut held)?;
    let mut count = 0;
    while count < keys.len() && replies.len() < REPLIES_LIMIT {
        if count % FETCH_TOGETHER == 0 {
            let end = keys.len().min(count + FETCH_TOGETHER);
            let items = held.fetch(&hashes[count..end]);
            items.iter().flatten().for_each(|item| item.touch_value());
        }
        let (hash, key) = (hashes[count], &keys[count]);
        get_hashed(b"MGET", hash, key, client.protocol, &mut held, replies)?;
        count += 1;
    }
    Some(count)
}

fn read_hash(
    name: &[u8],
    request: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let hash = hash_key(&request[1]);
    let shard = lock_shard(hash, held)?;
    let item = counts::found(shard.get(hash, &request[1]));
    let fields = match item.map(|item| item.value().group()) {
        Some(Ok(Group::Hash(hash))) => Some(hash),
        Some(_) => {
            replies.extend(WRONG_TYPE.as_bytes());
            return Some(());
        }
        None => None,
    };
    let now = fields.map_or(NEVER, Hash::reading_time);
    let count = || fields.map_or(0, |fields| fields.count_unexpired(now));
    let find = |field: &Key| fields.and_then(|fields| fields.get_at(field, now));
    match name {
        b"HLEN" => {
            write_integer(b':', fields.map_or(0, Hash::len) as i64, replies);
        }
        b"HEXISTS" => {
            let found = i32::from(find(&request[2]).is_some());
            write!(replies, ":{found}\r\n").ok()?;
        }
        b"HGETALL" => {
            if protocol == 3 {
                write!(replies, "%{}\r\n", count()).ok()?;
            } else {
                write!(replies, "*{}\r\n", count() * 2).ok()?;
            }
            fields.map_or(Some(()), |fields| {
                fields.visit(now, |field, value| {
                    bulk(field, replies)?;
                    bulk(value, replies)
                })
            })?;
        }
        b"HKEYS" | b"HVALS" => {
            write!(replies, "*{}\r\n", count()).ok()?;
            fields.map_or(Some(()), |fields| {
                fields.visit(now, |field, value| {
                    bulk(if name == b"HKEYS" { field } else { value }, replies)
                })
            })?;
        }
        _ => {
            if name == b"HMGET" {
                write!(replies, "*{}\r\n", request.len() - 2).ok()?;
            }
            let mut show = |value: Option<&[u8]>| match value {
                Some(value) => bulk(value, replies),
                None => {
                    missing(protocol, replies);
                    Some(())
                }
            };
            for names in request[2..].chunks(TOUCHED_TOGETHER) {
                if let [name] = names {
                    show(find(name))?;
                    continue;
                }
                let values = fields.map(|fields| fields.find_values(names, now));
                for value in &values.unwrap_or_default()[..names.len()] {
                    show(*value)?;
                }
            }
        }
    }
    Some(())
}

fn read_list(
    key: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
    read: impl FnOnce(&List, &mut Vec<u8>) -> Option<()>,
) -> Option<()> {
    let hash = hash_key(key);
    let shard = lock_shard(hash, held)?;
    match counts::found(shard.get(hash, key)).map(|item| item.value().group()) {
        Some(Ok(Group::List(list))) => read(list, replies),
        Some(_) => {
            replies.extend(WRONG_TYPE.as_bytes());
            Some(())
        }
        None => read(&List::default(), replies),
    }
}

fn read_set(
    key: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
    read: impl FnOnce(&Set, &mut Vec<u8>) -> Option<()>,
) -> Option<()> {
    let hash = hash_key(key);
    let shard = lock_shard(hash, held)?;
    match counts::found(shard.get(hash, key)).map(|item| item.value().group()) {
        Some(Ok(Group::Set(set))) => read(set, replies),
        Some(_) => {
            replies.extend(WRONG_TYPE.as_bytes());
            Some(())
        }
        None => read(&Set::default(), replies),
    }
}

fn change_group<T>(
    key: &[u8],
    new: Option<fn() -> Group>,
    held: &mut Locks,
    change: impl FnOnce(&mut Group) -> Outcome<(T, usize)>,
) -> Option<Outcome<Option<T>>> {
    change_group_at(key, new, None, held, |group, _| change(group))
}

fn change_group_at<T>(
    key: &[u8],
    new: Option<fn() -> Group>,
    time: Option<i64>,
    held: &mut Locks,
    change: impl FnOnce(&mut Group, i64) -> Outcome<(T, usize)>,
) -> Option<Outcome<Option<T>>> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let mut removed = None;
    let (current, now) = shard.find_current(hash, key, time).unzip();
    let is_new = current.is_none();
    if is_new {
        let Some(new) = new else {
            return Some(Ok(None));
        };
        let expired = shard.insert(hash, key.into(), Value::Group(Box::new(new())), NEVER);
        shard.drop_later(expired);
    }
    let position = current.or_else(|| shard.find(hash, key))?;
    let item = &mut shard.rows.items[position];
    let (memory, first) = (item.limited_memory(), item.value().first_expiry());
    let Some(group) = item.group_mut() else {
        return Some(Err(WRONG_TYPE));
    };
    let before = group.len();
    let changed = change(group, now.unwrap_or(NEVER));
    let after = group.len();
    let counted = changed.as_ref().map_or(0, |(_, count)| *count);
    let changes = counted.max(before.abs_diff(after));
    change_stored(memory, item.limited_memory());
    let new_first = item.value().first_expiry();
    shard.change_field_end(position, first, new_first);
    if after == 0 {
        removed = Some(shard.remove_at(position));
        shard.count_changes(changes.saturating_sub(1) as i64);
    } else if changes > usize::from(is_new) {
        shard.mark_changes(key, changes - usize::from(is_new));
    }
    drop(shard);
    drop(removed);
    Some(changed.map(|(result, _)| Some(result)))
}

fn change_hash(
    key: &[u8],
    count: usize,
    held: &mut Locks,
    replies: &mut Vec<u8>,
    change: impl FnOnce(&mut Hash, i64) -> Outcome<Option<i64>>,
) -> Option<()> {
    let new = (count > 0).then_some((|| Group::Hash(Hash::default())) as fn() -> Group);
    let changed = change_group_at(key, new, None, held, |group, now| match group {
        Group::Hash(hash) => Ok((change(hash, now)?, count)),
        _ => Err(WRONG_TYPE),
    })?;
    match changed.map(|number| number.unwrap_or(Some(0))) {
        Ok(Some(number)) => write_integer(b':', number, replies),
        Ok(None) => replies.extend(b"+OK\r\n"),
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

fn change_list<T>(
    key: &[u8],
    create: bool,
    held: &mut Locks,
    change: impl FnOnce(&mut List) -> T,
) -> Option<Outcome<Option<T>>> {
    let new = create.then_some((|| Group::List(List::default())) as fn() -> Group);
    change_group(key, new, held, |group| match group {
        Group::List(list) => Ok((change(list), 0)),
        _ => Err(WRONG_TYPE),
    })
}

fn change_set<T>(
    key: &[u8],
    create: bool,
    held: &mut Locks,
    change: impl FnOnce(&mut Set) -> T,
) -> Option<Outcome<Option<T>>> {
    let new = create.then_some((|| Group::Set(Set::default())) as fn() -> Group);
    change_group(key, new, held, |group| match group {
        Group::Set(set) => Ok((change(set), 0)),
        _ => Err(WRONG_TYPE),
    })
}

fn push(
    key: &[u8],
    values: &mut [Key],
    in_front: bool,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let pushed = change_list(key, true, held, |list| {
        list.push(values, in_front);
        list.len()
    })?;
    match pushed {
        Ok(length) => write_integer(b':', length? as i64, replies),
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

fn take(
    key: &[u8],
    count: usize,
    in_front: bool,
    held: &mut Locks,
) -> Option<Outcome<Option<Vec<Key>>>> {
    change_list(key, false, held, |list| {
        let length = list.len();
        let count = count.min(length);
        if in_front {
            return list.take(0..count);
        }
        let mut taken = list.take(length - count..length);
        taken.reverse();
        taken
    })
}

fn trim(key: &[u8], positions: (i64, i64), held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let trimmed = change_list(key, false, held, |list| {
        let length = list.len();
        let kept = find_range(positions, length);
        (list.take(kept.end..length), list.take(0..kept.start))
    })?;
    let reply = trimmed.map_or_else(|error| error, |_| "+OK\r\n");
    replies.extend(reply.as_bytes());
    Some(())
}

fn read_positions(first: &[u8], last: &[u8]) -> Option<(i64, i64)> {
    let first = parse_number(first, i64::MIN..=i64::MAX)?;
    let last = parse_number(last, i64::MIN..=i64::MAX)?;
    Some((first, last))
}

fn from_start(position: i64, length: usize) -> i64 {
    if position < 0 {
        position + length as i64
    } else {
        position
    }
}

fn find_range((first, last): (i64, i64), length: usize) -> Range<usize> {
    let limit = length as i64;
    let start = from_start(first, length).clamp(0, limit);
    let end = from_start(last, length).saturating_add(1);
    start as usize..end.clamp(start, limit) as usize
}

fn set_kind(protocol: i64) -> char {
    if protocol == 3 { '~' } else { '*' }
}

fn missing(protocol: i64, replies: &mut Vec<u8>) {
    let reply: &[u8] = if protocol == 3 { b"_\r\n" } else { b"$-1\r\n" };
    replies.extend(reply);
}

fn set(
    key: &mut Key,
    value: &mut Key,
    options: std::result::Result<SetOptions, String>,
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match options {
        Ok(options) => {
            let hash = hash_key(key);
            let mut shard = lock_shard(hash, held)?;
            let shows_before = options.reply == SetReply::Before;
            let needs_text = shows_before || options.compared.is_some();
            let reads = options.keeps_expiry || options.condition.is_some() || needs_text;
            let before = if reads { shard.get(hash, key) } else { None };
            if shows_before {
                counts::found(before);
            }
            if needs_text {
                match before.map(Item::value) {
                    Some(View::Text(text)) if shows_before => bulk(text, replies)?,
                    Some(View::Group(_)) => {
                        replies.extend(WRONG_TYPE.as_bytes());
                        return Some(());
                    }
                    None if shows_before => missing(protocol, replies),
                    _ => {}
                }
            }
            let is_present = before.is_some();
            let found = before.map(Item::value);
            let is_equal =
                |other: &Key| matches!(found, Some(View::Text(text)) if *text == **other);
            let agrees = |(other, wanted)| is_equal(other) == wanted;
            let is_set = options.condition.is_none_or(|wanted| wanted == is_present)
                && options.compared.is_none_or(agrees);
            if is_set {
                let kept = before.filter(|_| options.keeps_expiry);
                let expiry = options.expiry.or(kept.map(Item::expiry));
                let value = Value::Text(mem::take(value));
                let replaced =
                    shard.insert_unless_past(hash, mem::take(key), value, expiry.unwrap_or(NEVER));
                drop(shard);
                drop(replaced);
            }
            match options.reply {
                SetReply::Before => {}
                SetReply::Number => write!(replies, ":{}\r\n", i32::from(is_set)).ok()?,
                SetReply::Status if is_set => replies.extend(b"+OK\r\n"),
                SetReply::Status => missing(protocol, replies),
            }
        }
        Err(error) => replies.extend(error.into_bytes()),
    }
    Some(())
}

fn delete(keys: &[Key], is_later: bool, held: &mut Locks) -> Option<usize> {
    if let [key] = keys {
        return delete_one(hash_key(key), key, is_later, held);
    }
    let hashes = lock_all(keys.iter(), held)?;
    let mut deleted = 0;
    for (hashes, keys) in in_groups(&hashes, keys) {
        held.fetch(hashes);
        held.fetch_last(hashes);
        for (hash, key) in hashes.iter().zip(keys) {
            deleted += delete_one(*hash, key, is_later, held)?;
        }
    }
    Some(deleted)
}

fn delete_one(hash: u64, key: &[u8], is_later: bool, held: &mut Locks) -> Option<usize> {
    let removed = lock_shard(hash, held)?.remove_and_check(hash, key, is_later);
    let was_present = removed.as_ref().is_some_and(|(_, present)| *present);
    let is_long =
        |(item, _): &(Item, bool)| item.value().group().map_or(0, Group::len) > FREED_AT_ONCE;
    if removed.as_ref().is_some_and(is_long) {
        let_others_run(|| drop(removed));
    }
    Some(usize::from(was_present))
}

fn lock_all(keys: impl Iterator<Item = impl AsRef<[u8]>>, held: &mut Locks) -> Option<Vec<u64>> {
    let hashes: Vec<_> = keys.map(|key| hash_key(key.as_ref())).collect();
    keys::lock(hashes.iter().map(|hash| find_shard(*hash)), held)?;
    Some(hashes)
}

fn set_all(pairs: &mut [[Key; 2]], only_new: bool, held: &mut Locks) -> Option<bool> {
    let hashes = lock_all(pairs.iter().map(|[key, _]| key), held)?;
    let hashed = hashes.iter().copied().zip(pairs.iter());
    for (hash, [key, _]) in hashed.filter(|_| only_new) {
        if lock_shard(hash, held)?.get(hash, key).is_some() {
            return Some(false);
        }
    }
    for (hashes, pairs) in hashes
        .chunks(FETCH_TOGETHER)
        .zip(pairs.chunks_mut(FETCH_TOGETHER))
    {
        held.fetch(hashes);
        for (hash, [key, value]) in hashes.iter().zip(pairs) {
            let value = Value::Text(mem::take(value));
            lock_shard(*hash, held)?.insert(*hash, mem::take(key), value, NEVER);
        }
    }
    Some(true)
}

fn get_and_remove(
    key: &[u8],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let found = shard.find(hash, key);
    let found = found.and_then(|position| Some((position, shard.item_at(position)?.value())));
    match counts::found(found) {
        Some((position, View::Text(text))) => {
            bulk(text, replies)?;
            let removed = shard.remove_known(position, true);
            drop(shard);
            drop(removed);
        }
        Some((_, View::Group(_))) => replies.extend(WRONG_TYPE.as_bytes()),
        None => missing(protocol, replies),
    }
    Some(())
}

fn read_options(options: &[Key]) -> std::result::Result<SetOptions<'_>, String> {
    let mut time = None;
    let mut condition = None;
    let mut compared = None;
    let mut keeps_expiry = false;
    let mut reply = SetReply::Status;
    let mut rest = options.iter();
    while let Some(option) = rest.next() {
        let option = option.to_ascii_uppercase();
        let agrees = match option.as_slice() {
            b"NX" | b"XX" => {
                let present = option == b"XX";
                condition
                    .replace(present)
                    .is_none_or(|before| before == present)
            }
            b"IFEQ" | b"IFNE" if compared.is_none() => {
                compared = rest.next().map(|other| (other, option == b"IFEQ"));
                compared.is_some()
            }
            b"EX" | b"PX" | b"EXAT" | b"PXAT" => {
                let unit = if option.starts_with(b"EX") { 1000 } else { 1 };
                let kind = (unit, option.ends_with(b"AT"));
                let before = time.replace((rest.next(), kind));
                before.is_none_or(|(_, before)| before == kind)
            }
            b"KEEPTTL" => {
                keeps_expiry = true;
                true
            }
            b"GET" => {
                reply = SetReply::Before;
                true
            }
            _ => false,
        };
        if !agrees
            || matches!(time, Some((None, _)))
            || keeps_expiry && time.is_some()
            || compared.is_some() && condition.is_some()
        {
            return Err(SYNTAX_ERROR.into());
        }
    }
    let expiry = match time {
        Some((Some(time), (unit, is_end))) => {
            let start = if is_end { 0 } else { now() };
            Some(read_expiry(time, unit, start, 1, "set")?)
        }
        _ => None,
    };
    Ok(SetOptions {
        expiry,
        keeps_expiry,
        condition,
        compared,
        reply,
    })
}

fn read_new_expiry(name: &[u8], time: &[u8], now: i64) -> std::result::Result<i64, String> {
    let (unit, command) = if name == b"EXPIRE" {
        (1000, "expire")
    } else {
        (1, "pexpire")
    };
    read_expiry(time, unit, now, i64::MIN, command)
}

fn read_expiry(
    time: &[u8],
    unit: i64,
    start: i64,
    least: i64,
    command: &str,
) -> std::result::Result<i64, String> {
    let time = parse_number(time, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
    let expiry = time
        .checked_mul(unit)
        .and_then(|time| time.checked_add(start));
    expiry
        .filter(|_| time >= least)
        .ok_or_else(|| format!("-ERR invalid expire time in '{command}' command\r\n"))
}

fn add(key: &mut Key, step: i64, held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let (before, expiry) = match shard
        .get(hash, key)
        .map(|item| (item.value(), item.expiry()))
    {
        Some((View::Text(text), expiry)) => (Some(text), expiry),
        Some((View::Group(_), _)) => {
            replies.extend(WRONG_TYPE.as_bytes());
            return Some(());
        }
        None => (None, NEVER),
    };
    match add_step(before, step, NOT_A_NUMBER) {
        Ok(sum) => {
            let text = sum.to_string().into_bytes();
            replies.push(b':');
            replies.extend(&text);
            replies.extend(b"\r\n");
            shard.insert(hash, mem::take(key), Value::Text(text.into()), expiry);
        }
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

fn add_step(
    before: Option<&[u8]>,
    step: i64,
    not_a_number: &'static str,
) -> std::result::Result<i64, &'static str> {
    let number = match before {
        Some(text) => parse_number(text, i64::MIN..=i64::MAX).ok_or(not_a_number)?,
        None => 0,
    };
    let sum = number.checked_add(step);
    sum.ok_or("-ERR increment or decrement would overflow\r\n")
}

fn check_before_login(
    name: &[u8],
    request: &[Key],
    client: &Client,
) -> std::result::Result<(), Vec<u8>> {
    match (name, request) {
        (b"QUIT", _) | (b"RESET", [_]) => Ok(()),
        (b"RESET", _) => Err("-ERR wrong number of arguments for 'reset' command\r\n".into()),
        (b"AUTH", [_, login @ ..]) => {
            let user = refusals::log_in(client, "AUTH", login, refusals::AT_TOP);
            Ok(user.map(drop)?)
        }
        (b"HELLO", [_, version, options @ ..]) => {
            let (_, user, _) = read_hello(version, options, client, refusals::AT_TOP)?;
            user.is_some().then_some(()).ok_or(HELLO_NO_LOGIN.into())
        }
        (b"HELLO", _) => Err(HELLO_NO_LOGIN.into()),
        (b"EXEC", _) => Err(EXEC_NO_LOGIN.into()),
        _ => Err(NO_LOGIN.into()),
    }
}

fn is_same(password: &[u8], given: &[u8]) -> bool {
    let mut difference = password.len() ^ given.len();
    for (byte, expected) in given.iter().zip(password.iter().cycle()) {
        difference = black_box(difference | usize::from(byte ^ expected));
    }
    difference == 0
}

fn select(number: &[u8]) -> Outcome<usize> {
    match parse_number(number, i64::MIN..=i64::MAX) {
        Some(database) if (0..database_count() as i64).contains(&database) => {
            open(database as usize);
            Ok(database as usize)
        }
        Some(-2147483648..=2147483647) => Err(NO_DATABASE),
        Some(_) => {
            Err("-ERR value is out of range, value must between -2147483648 and 2147483647\r\n")
        }
        None => Err(NOT_A_NUMBER),
    }
}

type Hello<'a> = (i64, Option<Arc<users::User>>, Option<&'a Key>);

fn find_context(held: &Locks) -> &'static str {
    [refusals::AT_TOP, refusals::IN_MULTI][usize::from(held.in_multi)]
}

fn read_hello<'a>(
    version: &[u8],
    options: &'a [Key],
    client: &Client,
    context: &'static str,
) -> std::result::Result<Hello<'a>, Vec<u8>> {
    let version = parse_number(version, i64::MIN..=i64::MAX)
        .ok_or("-ERR Protocol version is not an integer or out of range\r\n")?;
    if !(2..=3).contains(&version) {
        return Err("-NOPROTO unsupported protocol version\r\n".into());
    }
    let mut login = None;
    let mut new_name = None;
    let mut rest = options.iter();
    while let Some(option) = rest.next() {
        if rest.len() > 1 && option.eq_ignore_ascii_case(b"AUTH") {
            login = rest.as_slice().get(..2);
            rest.nth(1);
            continue;
        }
        let name = rest.next();
        match name.filter(|_| option.eq_ignore_ascii_case(b"SETNAME")) {
            Some(name) => {
                check_client_name(name)?;
                new_name = Some(name);
            }
            None => {
                let shown = shorten(option, option.len());
                return Err([b"-ERR Syntax error in HELLO option '", &*shown, b"'\r\n"].concat());
            }
        }
    }
    let user = login.map(|login| refusals::log_in(client, "HELLO", login, context));
    let user = user.transpose()?;
    Ok((version, user, new_name))
}

fn check_client_name(name: &[u8]) -> std::result::Result<(), &'static str> {
    if name.iter().all(u8::is_ascii_graphic) {
        Ok(())
    } else {
        Err("-ERR Client names cannot contain spaces, newlines or special characters.\r\n")
    }
}

fn describe_server(Client { id, protocol, .. }: &Client) -> Vec<u8> {
    let version = env!("CARGO_PKG_VERSION");
    let zone = zone::describe();
    let count = 6 + usize::from(!zone.is_empty());
    let (kind, size) = [('*', 2), ('%', 1)][usize::from(*protocol == 3)];
    let fields = [
        &format!("{kind}{}", count * size),
        "$6\r\nserver\r\n$7\r\nhotkeep",
        &format!("$7\r\nversion\r\n${}\r\n{version}", version.len()),
        &format!("$5\r\nproto\r\n:{protocol}\r\n$2\r\nid\r\n:{id}"),
        &format!("$4\r\nmode\r\n${}\r\n{}", mode().len(), mode()),
        "$4\r\nrole\r\n$6\r\nmaster\r\n",
    ];
    [fields.join("\r\n").into_bytes(), zone].concat()
}

fn wrong_number(name: &[u8], replies: &mut Vec<u8>) {
    replies.extend(b"-ERR wrong number of arguments for '");
    replies.extend(name.to_ascii_lowercase());
    replies.extend(b"' command\r\n");
}

fn unknown_command(name: &[u8], arguments: &[Key]) -> Vec<u8> {
    let mut beginning = Vec::new();
    for argument in arguments {
        if beginning.len() >= ERROR_LIMIT {
            break;
        }
        let shown = shorten(argument, ERROR_LIMIT - beginning.len());
        beginning.extend([b"'", shown.as_slice(), b"' "].concat());
    }
    [
        b"-ERR unknown command '".as_slice(),
        &shorten(name, ERROR_LIMIT),
        b"', with args beginning with: ",
        &beginning,
        b"\r\n",
    ]
    .concat()
}

fn shorten(bytes: &[u8], limit: usize) -> Vec<u8> {
    let bytes = bytes.iter().take(limit).take_while(|byte| **byte != 0);
    bytes
        .map(|byte| match byte {
            b'\r' | b'\n' => b' ',
            _ => *byte,
        })
        .collect()
}

fn write_integer(kind: u8, number: i64, replies: &mut Vec<u8>) {
    let digit = |digit: i64| digit as u8 + b'0';
    match number {
        0..10 => replies.extend_from_slice(&[kind, digit(number), b'\r', b'\n']),
        10..100 => {
            let (tens, ones) = (digit(number / 10), digit(number % 10));
            replies.extend_from_slice(&[kind, tens, ones, b'\r', b'\n']);
        }
        _ => {
            replies.push(kind);
            replies.extend_from_slice(number.format_into(&mut NumBuffer::new()).as_bytes());
            replies.extend_from_slice(b"\r\n");
        }
    }
}

fn bulk(bytes: &[u8], replies: &mut Vec<u8>) -> Option<()> {
    write_bulk(bytes, replies)
}

#[inline(always)]
fn write_bulk(bytes: &[u8], replies: &mut Vec<u8>) -> Option<()> {
    replies.reserve(bytes.len() + BULK_EXTRA);
    write_integer(b'$', bytes.len() as i64, replies);
    replies.extend(bytes);
    replies.extend(b"\r\n");
    Some(())
}

fn bulks(
    kind: char,
    count: usize,
    values: impl Iterator<Item = impl AsRef<[u8]>>,
    replies: &mut Vec<u8>,
) -> Option<()> {
    write_integer(kind as u8, count as i64, replies);
    for value in values {
        bulk(value.as_ref(), replies)?;
    }
    Some(())
}
