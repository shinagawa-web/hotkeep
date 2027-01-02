use std::array;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::io;
use std::mem::size_of;
use std::net::SocketAddr;
use std::os::fd::AsRawFd;
use std::slice;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicI64, AtomicU8, AtomicU32, AtomicU64, AtomicUsize,
    Ordering::Relaxed,
};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::task::Waker;
use std::time::{Duration, Instant};

use tokio::net::TcpStream;
use tokio::task::AbortHandle;
use tokio::time::{sleep, timeout};

use crate::blocking::{Caller, UNBLOCKED, Waiting};
use crate::channels::{Inbox, Subscriptions};
use crate::counts::{self, EVICTED_CLIENTS, TOO_SLOW};
use crate::ending::Ending;
use crate::forwarding::Forwarding;
use crate::measures::{IDLE_TIME, SETTINGS, hold};
use crate::migrate::Migration;
use crate::replicas::Wait;
use crate::saving::Saving;
use crate::tracking::{self, Tracker};
use crate::users::{self, User};
use crate::valkey_feed::{Announced, Asked};
use crate::watch::Watched;
use crate::{
    CLOSE_LIMIT, ERROR_LIMIT, Key, SYNTAX_ERROR, Transaction, bulk, check_client_name,
    database_count, help, importing, limits, listening, missing, parse_number, pause, shorten,
    show_text,
};

const SUBCOMMANDS: [(&str, usize); 20] = [
    ("caching", 3),
    ("capa", 3),
    ("getname", 2),
    ("getredir", 2),
    ("help", 2),
    ("id", 2),
    ("import-source", 3),
    ("info", 2),
    ("kill", 3),
    ("list", 2),
    ("no-evict", 3),
    ("no-touch", 3),
    ("pause", 3),
    ("reply", 3),
    ("setinfo", 4),
    ("setname", 3),
    ("tracking", 3),
    ("trackinginfo", 2),
    ("unblock", 3),
    ("unpause", 2),
];

const FLAGS: [char; 13] = [
    'O', 'S', 'M', 'P', 'x', 'b', 't', 'R', 'B', 'U', 'r', 'e', 'I',
];
pub const MONITOR: usize = 0;
pub const REPLICA: usize = 1;
pub const PRIMARY: usize = 2;
const SUBSCRIBED: usize = 3;
const OPEN: usize = 4;
pub const BLOCKED: usize = 5;
pub const TRACKING: usize = 6;
pub const BROKEN: usize = 7;
pub const BROADCASTING: usize = 8;
const UNIX: usize = 9;
pub const READING: usize = 10;
pub const EXEMPT: usize = 11;
pub const IMPORTING: usize = 12;
pub const NO_REDIRECTION: i64 = -1;
pub const UNREAD: usize = 0;
pub const FREE: usize = 1;
const WORDS: usize = 2;
const QUEUED_MEMORY: usize = 3;
const WATCHED_MEMORY: usize = 4;
pub const NAMES_MEMORY: usize = 5;
pub const ROOM: usize = 6;
pub const UNSENT: usize = 7;
pub const RECEIVED: usize = 8;
pub const SENT: usize = 9;
const CALLS: usize = 10;
const PEAK: usize = 11;
const PEAK_START: usize = 12;
const PEAK_SECONDS: usize = 5;
const RECENT: usize = 8;
const REPLY_BUFFER: usize = 16384;
const KNOWN_FLAGS: &[u8] = b"bcdehirtuxABEHIMNOPRSTU";
const END_PAUSE: Duration = Duration::from_millis(1);
const NO_CLIENT: &str = "-ERR No such client\r\n";
const REDIRECT: &[u8] = b"r";
const NOT_AN_ID: &str = "-ERR value is not an integer or out of range\r\n";
const WRONG_REASON: &str = "-ERR CLIENT UNBLOCK reason should be TIMEOUT or ERROR\r\n";
const BAD_ID: &str = "-ERR client-id should be greater than 0\r\n";

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static CLIENTS: Mutex<BTreeMap<u64, Arc<Listed>>> = Mutex::new(BTreeMap::new());
static LARGEST: Mutex<[[usize; 2]; RECENT]> = Mutex::new([[0; 2]; RECENT]);
static PREFERRED: AtomicUsize = AtomicUsize::new(0);

pub type Queued = [AtomicUsize; 3];

pub struct Listed {
    id: u64,
    address: SocketAddr,
    is_preferred: bool,
    local_address: SocketAddr,
    file: i32,
    start: Instant,
    pub task: Arc<OnceLock<AbortHandle>>,
    names: Mutex<[Key; 3]>,
    caller: Mutex<Weak<Caller>>,
    protocol: AtomicU8,
    database: AtomicU8,
    last_use: AtomicU32,
    command: [AtomicU64; 4],
    flags: [AtomicBool; 13],
    subscriptions: [AtomicU32; 3],
    queued: AtomicI32,
    watched: AtomicU32,
    watching: OnceLock<Arc<Watched>>,
    is_killed: AtomicBool,
    is_protected: AtomicBool,
    can_redirect: AtomicBool,
    sizes: [AtomicUsize; 13],
    messages: Mutex<Weak<Queued>>,
    redirection: AtomicI64,
    pub inbox: Mutex<Inbox>,
    is_offered: AtomicBool,
    moved: AtomicUsize,
    last_move: AtomicU32,
    slow_since: AtomicU64,
    waker: OnceLock<Waker>,
    user: Mutex<Key>,
}

enum Wanted {
    Text(Vec<u8>),
    Flags(Vec<u8>),
    Ids(BTreeSet<u64>),
    Least(u64),
}

#[derive(Clone, Copy, PartialEq)]
enum Replying {
    On,
    Off,
    SkipNext,
    Skip,
}

struct Filters {
    wanted: BTreeMap<Vec<u8>, Wanted>,
    skipped: Option<u64>,
}

pub struct Client {
    pub id: u64,
    pub protocol: i64,
    pub database: usize,
    pub is_asking: bool,
    pub has_asked: bool,
    pub is_reading: bool,
    pub leaves_idle_time: bool,
    pub waiting: Option<Waiting>,
    pub migration: Option<Box<Migration>>,
    pub forwarding: Option<Box<Forwarding>>,
    pub stopped: Option<Box<Transaction>>,
    pub follower: Option<Vec<Key>>,
    pub user: Arc<User>,
    pub is_unlimited: bool,
    is_link: bool,
    version: u64,
    pub announced: Announced,
    pub asked: Option<Asked>,
    pub wait: Option<Wait>,
    pub written: u64,
    pub saving: Option<Box<Saving>>,
    pub ending: Option<Box<Ending>>,
    pub task: Arc<OnceLock<AbortHandle>>,
    pub subscriptions: Option<Box<Subscriptions>>,
    pub address: SocketAddr,
    pub tracker: Option<Arc<Tracker>>,
    pub is_chosen: bool,
    pub has_tracked: bool,
    pub is_monitor: bool,
    pub line: String,
    pub listed: Arc<Listed>,
    pub killed: Option<Vec<AbortHandle>>,
    pub last_reply: Option<usize>,
    pub is_refused: bool,
    pub is_sent: bool,
    pub has_paused: bool,
    pub script_error: Vec<u8>,
    replying: Replying,
    pushed: Vec<u8>,
}

impl Client {
    pub fn new(stream: &TcpStream, address: SocketAddr, is_link: bool) -> Option<Client> {
        let id = NEXT_ID.fetch_add(1, Relaxed);
        let listed = Arc::new(Listed::new(id, stream, address));
        let is_preferred = listed.is_preferred;
        let mut clients = hold(&CLIENTS);
        let (all, preferred) = (clients.len(), PREFERRED.load(Relaxed));
        let is_let_in = is_link || limits::has_place(all, preferred, is_preferred);
        is_let_in.then(|| clients.insert(id, listed.clone()))?;
        PREFERRED.fetch_add(is_preferred.into(), Relaxed);
        drop(clients);
        let version = users::version();
        let user = users::find_default();
        Some(Client {
            id,
            protocol: 2,
            database: 0,
            is_asking: false,
            has_asked: false,
            is_reading: false,
            leaves_idle_time: false,
            waiting: None,
            migration: None,
            forwarding: None,
            stopped: None,
            follower: None,
            is_unlimited: user.is_unlimited(),
            user,
            is_link: false,
            version,
            announced: Announced::default(),
            asked: None,
            wait: None,
            written: 0,
            saving: None,
            ending: None,
            task: listed.task.clone(),
            subscriptions: None,
            address,
            tracker: None,
            is_chosen: false,
            has_tracked: false,
            is_monitor: false,
            line: String::new(),
            listed,
            killed: None,
            last_reply: None,
            is_refused: false,
            is_sent: false,
            has_paused: false,
            script_error: Vec::new(),
            replying: Replying::On,
            pushed: Vec::new(),
        })
    }

    pub fn change(&mut self, protocol: i64, name: Option<&Key>) {
        self.protocol = protocol;
        self.listed.protocol.store(protocol as u8, Relaxed);
        if let Some(name) = name {
            hold(&self.listed.names)[0].clone_from(name);
        }
    }

    pub fn name(&self) -> Key {
        hold(&self.listed.names)[0].clone()
    }

    pub fn select(&mut self, database: usize) {
        self.database = database;
        self.listed.database.store(database as u8, Relaxed);
    }

    pub fn set_user(&mut self, user: Arc<User>) {
        self.is_unlimited = user.is_unlimited();
        hold(&self.listed.user).clone_from(&user.name);
        self.user = user;
    }

    /// Lets the commands of the primary run, whatever the users here may do.
    pub fn trust(&mut self) {
        self.is_link = true;
        self.is_unlimited = true;
    }

    /// Takes the rights that the user has now.
    pub fn follow_users(&mut self) {
        let version = users::version();
        if version != self.version && !self.is_link {
            self.version = version;
            if let Some(user) = users::find(&self.user.name) {
                self.set_user(user);
            }
        }
    }

    pub fn is_usual(&self) -> bool {
        self.subscriptions.is_none()
            && self.is_unlimited
            && !self.is_asking
            && !self.has_asked
            && !self.leaves_idle_time
            && self.replying == Replying::On
    }

    pub fn is_silent(&self) -> bool {
        self.replying != Replying::On
    }

    pub fn misses_lines(&self) -> bool {
        matches!(self.replying, Replying::Off | Replying::Skip)
    }

    pub fn keep_pushed(&mut self, pushed: &[u8]) {
        if self.is_silent() {
            self.pushed.extend(pushed);
        }
    }

    pub fn drop_replies(&mut self, start: usize, replies: &mut Vec<u8>) {
        if self.is_silent() {
            replies.truncate(start);
            replies.append(&mut self.pushed);
        }
    }

    pub fn end_skip(&mut self) {
        self.replying = match self.replying {
            Replying::SkipNext => Replying::Skip,
            Replying::Skip => Replying::On,
            other => other,
        };
    }

    pub fn reset_replying(&mut self) {
        if self.replying == Replying::Off {
            self.replying = Replying::On;
        }
    }

    fn change_replying(&mut self, value: &[u8]) -> Result<(), Vec<u8>> {
        self.replying = match &*value.to_ascii_uppercase() {
            b"ON" => Replying::On,
            b"OFF" => Replying::Off,
            b"SKIP" if self.replying == Replying::Off => Replying::Off,
            b"SKIP" => Replying::SkipNext,
            _ => return Err(SYNTAX_ERROR.into()),
        };
        Ok(())
    }

    pub fn leave(&mut self) {
        let mut clients = hold(&CLIENTS);
        if let Some(listed) = clients.remove(&self.id) {
            PREFERRED.fetch_sub(listed.is_preferred.into(), Relaxed);
        }
        drop(clients);
        tracking::leave(self);
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.leave();
    }
}

impl Listed {
    fn new(id: u64, stream: &TcpStream, address: SocketAddr) -> Listed {
        Listed {
            id,
            address,
            is_preferred: limits::is_preferred(address.ip()),
            local_address: stream.local_addr().unwrap_or(address),
            file: stream.as_raw_fd(),
            start: Instant::now(),
            task: Arc::default(),
            names: Mutex::default(),
            caller: Mutex::default(),
            protocol: AtomicU8::new(2),
            database: AtomicU8::new(0),
            last_use: AtomicU32::new(0),
            command: Default::default(),
            flags: array::from_fn(|flag| (flag == UNIX && listening::is_unix(address)).into()),
            subscriptions: Default::default(),
            queued: AtomicI32::new(-1),
            watched: AtomicU32::new(0),
            watching: OnceLock::new(),
            is_killed: AtomicBool::new(false),
            is_protected: AtomicBool::new(false),
            can_redirect: AtomicBool::new(false),
            sizes: Default::default(),
            messages: Mutex::default(),
            redirection: AtomicI64::new(NO_REDIRECTION),
            inbox: Mutex::default(),
            is_offered: AtomicBool::new(false),
            moved: AtomicUsize::new(0),
            last_move: AtomicU32::new(0),
            slow_since: AtomicU64::new(u64::MAX),
            waker: OnceLock::new(),
            user: Mutex::new(Key::from(*b"default")),
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn is_v6(&self) -> bool {
        self.address.ip().to_canonical().is_ipv6()
    }

    pub fn note_redirection(&self, redirection: i64) {
        self.redirection.store(redirection, Relaxed);
    }

    pub fn redirection(&self) -> i64 {
        self.redirection.load(Relaxed)
    }

    /// Notes if messages wait that the client does not expect.
    pub fn offer(&self, is_offered: bool) {
        self.is_offered.store(is_offered, Relaxed);
    }

    pub fn is_offered(&self) -> bool {
        self.is_offered.load(Relaxed)
    }

    pub fn keep_waker(&self, waker: &Waker) {
        self.waker.get_or_init(|| waker.clone());
    }

    pub fn wake(&self) {
        self.waker.get().inspect(|waker| waker.wake_by_ref());
    }

    pub fn note_use(&self, now: Instant) {
        let seconds = (now - self.start).as_secs() as u32;
        self.last_use.store(seconds, Relaxed);
    }

    pub fn note_command(&self, name: [u64; 4]) {
        for (part, new) in self.command.iter().zip(name) {
            part.store(new, Relaxed);
        }
    }

    #[inline(always)]
    pub fn note(&self, size: usize, value: usize) {
        if self.sizes[size].load(Relaxed) != value {
            self.sizes[size].store(value, Relaxed);
        }
    }

    pub fn note_replies(&self, length: usize) {
        let now = self.last_use.load(Relaxed) as usize;
        let is_over = now >= self.size(PEAK_START) + PEAK_SECONDS;
        if is_over {
            self.note(PEAK_START, now);
        }
        if is_over || length > self.size(PEAK) {
            self.note(PEAK, length);
        }
    }

    fn peak(&self) -> usize {
        let is_over = self.age() as usize >= self.size(PEAK_START) + PEAK_SECONDS;
        self.size(PEAK) * usize::from(!is_over)
    }

    pub fn add_calls(&self, count: usize) {
        self.note(CALLS, self.size(CALLS) + count);
    }

    pub fn note_words(&self, request: &[Key]) {
        self.note(WORDS, request.iter().map(|word| word.len()).sum());
    }

    pub fn note_messages(&self, waiting: &Arc<Queued>) {
        *hold(&self.messages) = Arc::downgrade(waiting);
    }

    fn size(&self, size: usize) -> usize {
        self.sizes[size].load(Relaxed)
    }

    pub fn note_kept(&self, queued: u64, watched: u64) {
        self.note(QUEUED_MEMORY, queued as usize);
        self.note(WATCHED_MEMORY, watched as usize);
    }

    pub fn note_watched(&self, watched: &Arc<Watched>) {
        self.watching.get_or_init(|| watched.clone());
    }

    pub fn note_open(&self, queued: Option<usize>, watched: usize) {
        let was_used = self.queued.load(Relaxed) >= 0 || watched > 0;
        let without = i32::from(was_used) - 1;
        let count = queued.map_or(without, |count| count as i32);
        self.queued.store(count, Relaxed);
        self.watched.store(watched as u32, Relaxed);
        self.set(OPEN, queued.is_some());
    }

    pub fn note_subscriptions(&self, counts: [usize; 3]) {
        for (count, new) in self.subscriptions.iter().zip(counts) {
            count.store(new as u32, Relaxed);
        }
        self.set(SUBSCRIBED, counts != [0; 3]);
    }

    pub fn note_caller(&self, caller: &Arc<Caller>) {
        *hold(&self.caller) = Arc::downgrade(caller);
    }

    fn unblock(&self, is_error: bool) -> bool {
        let caller = hold(&self.caller).upgrade();
        let sender = caller.and_then(|caller| hold(&caller).take());
        let sender = sender.filter(|sender| !sender.is_closed());
        let sent = sender.map(|sender| is_error.then(|| sender.send(UNBLOCKED.into())));
        sent.is_some()
    }

    pub fn set(&self, flag: usize, is_on: bool) {
        self.flags[flag].store(is_on, Relaxed);
    }

    pub fn has(&self, flag: usize) -> bool {
        self.flags[flag].load(Relaxed)
    }

    pub fn is_killed(&self) -> bool {
        self.is_killed.load(Relaxed)
    }

    /// Keeps the connection when others want to end it.
    pub fn protect(&self) {
        self.is_protected.store(true, Relaxed);
    }

    fn kill(&self) -> Option<AbortHandle> {
        self.is_killed.store(true, Relaxed);
        let task = self.task.get().cloned();
        task.as_ref().inspect(|task| task.abort());
        let caller = hold(&self.caller).upgrade();
        caller.inspect(|caller| drop(hold(caller).take()));
        task
    }

    fn age(&self) -> u64 {
        self.start.elapsed().as_secs()
    }

    fn idle(&self) -> u64 {
        self.age()
            .saturating_sub(self.last_use.load(Relaxed).into())
    }

    fn is_at_work(&self) -> bool {
        let stays = [MONITOR, REPLICA, PRIMARY, SUBSCRIBED, BLOCKED];
        let moved = self.size(RECEIVED) + self.size(SENT);
        moved != self.moved.swap(moved, Relaxed)
            || self.size(WORDS) > 0
            || stays.iter().any(|flag| self.has(*flag))
    }

    fn is_idle_for(&self, seconds: u64) -> bool {
        let age = self.age();
        if self.is_at_work() {
            self.last_move.store(age as u32, Relaxed);
        }
        let last = self.last_move.load(Relaxed);
        let last = last.max(self.last_use.load(Relaxed));
        age.saturating_sub(last.into()) > seconds
    }

    fn flags(&self) -> String {
        let shown = FLAGS.iter().enumerate();
        let shown = shown.filter(|(flag, _)| self.has(*flag));
        let shown: String = shown.map(|(_, letter)| letter).collect();
        if shown.is_empty() { "N".into() } else { shown }
    }

    fn abilities(&self) -> &'static [u8] {
        &REDIRECT[..usize::from(self.can_redirect())]
    }

    pub fn can_redirect(&self) -> bool {
        self.can_redirect.load(Relaxed)
    }

    fn command(&self) -> String {
        let bytes = self.command.each_ref();
        let bytes = bytes.map(|part| part.load(Relaxed).to_le_bytes()).concat();
        let shown = String::from_utf8_lossy(&bytes);
        let shown = shown.trim_end_matches('\0');
        if shown.is_empty() { "NULL" } else { shown }.into()
    }

    fn kind(&self) -> &'static str {
        let kinds = [
            (PRIMARY, "primary"),
            (REPLICA, "replica"),
            (SUBSCRIBED, "pubsub"),
        ];
        let kind = kinds.iter().find(|(flag, _)| self.has(*flag));
        kind.map_or("normal", |(_, kind)| kind)
    }

    fn class(&self) -> usize {
        match self.kind() {
            "replica" => limits::OF_REPLICA,
            "pubsub" => limits::LISTENING,
            _ => limits::NORMAL,
        }
    }

    pub fn check_reply(&self, length: usize) -> io::Result<()> {
        if length > REPLY_BUFFER && !self.has(REPLICA) {
            self.check_unsent(length - REPLY_BUFFER)?;
        }
        Ok(())
    }

    pub fn check_unsent(&self, length: usize) -> io::Result<()> {
        if length > limits::most_unsent(self.class()) {
            counts::add(TOO_SLOW, 1);
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        Ok(())
    }

    fn is_too_slow(&self) -> bool {
        let class = self.class();
        let messages = hold(&self.messages).upgrade();
        let queued = messages
            .as_ref()
            .map_or(0, |queued| queued[1].load(Relaxed));
        let (most, seconds) = limits::soft_unsent(class);
        let unsent = self.size(UNSENT) + queued;
        let now = self.age();
        let since = [u64::MAX, self.slow_since.load(Relaxed).min(now)];
        let since = since[usize::from(unsent > most)];
        self.slow_since.store(since, Relaxed);
        let is_slow =
            unsent > limits::most_unsent(class) || since < u64::MAX && now - since >= seconds;
        is_slow && messages.is_none_or(|queued| is_first_end(&queued))
    }

    fn find_sizes(&self) -> [usize; 9] {
        let sizes = [UNREAD, FREE, WORDS, QUEUED_MEMORY, UNSENT, ROOM];
        let [unread, free, words, queued, unsent, room] = sizes.map(|size| self.size(size));
        let room = room.max(unsent);
        let messages = hold(&self.messages).upgrade();
        let [count, messages, _] = messages.map_or([0; 3], |waiting| {
            waiting.each_ref().map(|part| part.load(Relaxed))
        });
        let more = unsent.saturating_sub(REPLY_BUFFER);
        let parts = count + usize::from(more > 0);
        let kept = self.size(WATCHED_MEMORY) + self.size(NAMES_MEMORY);
        let own = size_of::<Client>() + size_of::<Listed>();
        let total = own + unread + free + words + queued + kept + room + messages;
        let (unsent, room) = (unsent - more, room - more);
        let outside = messages + more;
        [
            unread, free, words, queued, unsent, room, parts, outside, total,
        ]
    }

    fn describe_sizes(&self) -> String {
        let [
            unread,
            free,
            words,
            queued,
            unsent,
            room,
            parts,
            outside,
            total,
        ] = self.find_sizes();
        let peak = self.peak();
        let events = ["r", "rw"][usize::from(unsent > 0)];
        format!(
            "qbuf={unread} qbuf-free={free} argv-mem={words} multi-mem={queued} rbs={room} \
             rbp={peak} obl={unsent} oll={parts} omem={outside} tot-mem={total} events={events}"
        )
    }

    pub fn describe(&self) -> String {
        let names = hold(&self.names).clone();
        let [name, library, version] = names.each_ref().map(|name| String::from_utf8_lossy(name));
        let [sub, psub, ssub] = self
            .subscriptions
            .each_ref()
            .map(|count| count.load(Relaxed));
        format!(
            "id={} addr={} laddr={} fd={} name={name} age={} idle={} flags={} capa={} db={} \
             sub={sub} psub={psub} ssub={ssub} multi={} watch={} {} cmd={} user={} \
             redir={} resp={} lib-name={library} lib-ver={version} tot-net-in={} \
             tot-net-out={} tot-cmds={}",
            self.id,
            listening::show_client(self.address),
            listening::show_client(self.local_address),
            self.file,
            self.age(),
            self.idle(),
            self.flags(),
            self.abilities().escape_ascii(),
            self.database.load(Relaxed),
            self.queued.load(Relaxed),
            self.watched.load(Relaxed),
            self.describe_sizes(),
            self.command(),
            String::from_utf8_lossy(&hold(&self.user)),
            self.redirection(),
            self.protocol.load(Relaxed),
            self.size(RECEIVED),
            self.size(SENT),
            self.size(CALLS),
        )
    }

    fn field(&self, option: &[u8]) -> Vec<u8> {
        match option {
            b"ADDR" => listening::show_client(self.address).into(),
            b"LADDR" => listening::show_client(self.local_address).into(),
            b"IP" if listening::is_unix(self.address) => Vec::new(),
            b"IP" => self.address.ip().to_string().into(),
            b"DB" => self.database.load(Relaxed).to_string().into(),
            b"TYPE" => self.kind().into(),
            b"NAME" => hold(&self.names)[0].to_vec(),
            b"LIB-NAME" => hold(&self.names)[1].to_vec(),
            b"LIB-VER" => hold(&self.names)[2].to_vec(),
            _ => hold(&self.user).to_vec(),
        }
    }

    fn matches(&self, option: &[u8], wanted: &Wanted) -> bool {
        let stem = option.strip_prefix(b"NOT-").unwrap_or(option);
        let is_same = match wanted {
            Wanted::Text(text) => !text.is_empty() && *text == self.field(stem),
            Wanted::Flags(flags) => {
                let own = match stem {
                    b"CAPA" => self.abilities().into(),
                    _ => self.flags().into_bytes(),
                };
                flags.iter().all(|flag| own.contains(flag))
            }
            Wanted::Ids(ids) => ids.contains(&self.id),
            Wanted::Least(least) if stem == b"IDLE" => self.idle() >= *least,
            Wanted::Least(least) => self.age() >= *least,
        };
        is_same == (stem == option)
    }
}

impl Filters {
    fn read(words: &[Key], own: u64, skips_own: bool) -> Result<Filters, Vec<u8>> {
        let mut filters = Filters {
            wanted: BTreeMap::new(),
            skipped: skips_own.then_some(own),
        };
        let mut rest = words;
        while let [option, after @ ..] = rest {
            let option = option.to_ascii_uppercase();
            if matches!(&*option, b"ID" | b"NOT-ID") && words.len() > 1 {
                rest = filters.add_ids(option, after)?;
                continue;
            }
            let [value, after @ ..] = after else {
                return Err(SYNTAX_ERROR.into());
            };
            if option == b"SKIPME" {
                filters.skipped = read_yes(value)?.then_some(own);
            } else {
                let wanted = read_wanted(&option, value)?;
                filters.wanted.insert(option, wanted);
            }
            rest = after;
        }
        Ok(filters)
    }

    fn add_ids<'a>(&mut self, option: Vec<u8>, words: &'a [Key]) -> Result<&'a [Key], Vec<u8>> {
        let mut ids = BTreeSet::new();
        let mut rest = words;
        while let [word, after @ ..] = rest
            && let Some(id) = parse_number(word, i64::MIN..=i64::MAX)
        {
            (id > 0).then_some(()).ok_or(BAD_ID)?;
            ids.insert(id as u64);
            rest = after;
        }
        if let Some(Wanted::Ids(before)) = self.wanted.get(&option) {
            ids.extend(before);
        }
        self.wanted.insert(option, Wanted::Ids(ids));
        Ok(rest)
    }

    fn find(&self) -> Vec<Arc<Listed>> {
        let clients = hold(&CLIENTS);
        let found = clients.values().filter(|client| {
            let mut wanted = self.wanted.iter();
            self.skipped != Some(client.id)
                && wanted.all(|(option, wanted)| client.matches(option, wanted))
        });
        found.cloned().collect()
    }
}

pub fn pack(name: &[u8]) -> [u64; 4] {
    let mut parts = [[0; 8]; 4];
    let name = name.to_ascii_lowercase();
    for (part, bytes) in parts.iter_mut().zip(name.chunks(8)) {
        part[..bytes.len()].copy_from_slice(bytes);
    }
    parts.map(u64::from_le_bytes)
}

pub async fn wait_for_end(tasks: Vec<AbortHandle>) {
    let ended = async {
        while !tasks.iter().all(AbortHandle::is_finished) {
            sleep(END_PAUSE).await;
        }
    };
    let _ = timeout(CLOSE_LIMIT, ended).await;
}

fn read_yes(value: &[u8]) -> Result<bool, Vec<u8>> {
    let is_yes = value.eq_ignore_ascii_case(b"YES");
    let is_known = is_yes || value.eq_ignore_ascii_case(b"NO");
    is_known.then_some(is_yes).ok_or(SYNTAX_ERROR.into())
}

fn read_wanted(option: &[u8], value: &[u8]) -> Result<Wanted, Vec<u8>> {
    let stem = option.strip_prefix(b"NOT-").unwrap_or(option);
    let shown = shorten(value, value.len());
    match stem {
        b"TYPE" => read_kind(value)
            .map(|kind| Wanted::Text(kind.into()))
            .ok_or([b"-ERR Unknown client type '", &*shown, b"'\r\n"].concat()),
        b"USER" if users::find(value).is_none() => {
            Err([b"-ERR No such user '", &*shown, b"'\r\n"].concat())
        }
        b"FLAGS" if !value.iter().all(|flag| KNOWN_FLAGS.contains(flag)) => {
            let place = ["NOT-FLAGS", "provided"][usize::from(stem == option)];
            let start = format!("-ERR Unknown flags found in the {place} filter: ");
            Err([start.as_bytes(), &*shown, b"\r\n"].concat())
        }
        b"CAPA" if !value.iter().all(|letter| REDIRECT.contains(letter)) => {
            let place = ["NOT-CAPA", "provided"][usize::from(stem == option)];
            let start = format!("-ERR Unknown capa found in the {place} filter: ");
            Err([start.as_bytes(), &*shown, b"\r\n"].concat())
        }
        b"CAPA" | b"FLAGS" => Ok(Wanted::Flags(value.into())),
        b"DB" => read_database(option, value),
        b"ADDR" | b"LADDR" | b"IP" | b"USER" | b"NAME" | b"LIB-NAME" | b"LIB-VER" => {
            Ok(Wanted::Text(value.into()))
        }
        b"MAXAGE" | b"IDLE" if stem == option => read_seconds(option, value),
        _ => Err(SYNTAX_ERROR.into()),
    }
}

fn read_kind(value: &[u8]) -> Option<&'static str> {
    match &*value.to_ascii_lowercase() {
        b"normal" => Some("normal"),
        b"pubsub" => Some("pubsub"),
        b"primary" | b"master" => Some("primary"),
        b"replica" | b"slave" => Some("replica"),
        _ => None,
    }
}

fn read_database(option: &[u8], value: &[u8]) -> Result<Wanted, Vec<u8>> {
    let option = String::from_utf8_lossy(option);
    let number = parse_number(value, i32::MIN.into()..=i32::MAX.into())
        .ok_or_else(|| format!("-ERR {option} is not an integer or out of range\r\n"))?;
    let last = database_count() as i64 - 1;
    (0..=last)
        .contains(&number)
        .then_some(Wanted::Text(value.into()))
        .ok_or(format!("-ERR {option} number should be between 0 and {last}\r\n").into())
}

fn read_seconds(option: &[u8], value: &[u8]) -> Result<Wanted, Vec<u8>> {
    let option = String::from_utf8_lossy(option).to_lowercase();
    let seconds = parse_number(value, i64::MIN..=i64::MAX)
        .ok_or_else(|| format!("-ERR {option} is not an integer or out of range\r\n"))?;
    (seconds > 0)
        .then_some(Wanted::Least(seconds as u64))
        .ok_or(format!("-ERR {option} should be greater than 0\r\n").into())
}

pub fn count() -> usize {
    hold(&CLIENTS).len()
}

pub fn count_preferred() -> usize {
    PREFERRED.load(Relaxed)
}

pub fn find(id: u64) -> Option<Arc<Listed>> {
    hold(&CLIENTS).get(&id).cloned()
}

pub fn count_waiting() -> [usize; 3] {
    let clients = hold(&CLIENTS);
    let subscribers = clients.values().filter(|client| client.has(SUBSCRIBED));
    let mut keys = BTreeSet::new();
    let watched = clients.values().filter_map(|client| client.watching.get());
    let watchers = watched.filter(|watched| watched.add_to(&mut keys)).count();
    [subscribers.count(), watchers, keys.len()]
}

/// The memory of the clients and that of the replicas.
pub fn memory() -> [usize; 2] {
    let mut total = [0; 2];
    for client in hold(&CLIENTS).values() {
        let [.., size] = client.find_sizes();
        total[usize::from(client.has(REPLICA))] += size;
    }
    total
}

pub fn list_ids() -> BTreeSet<u64> {
    hold(&CLIENTS).keys().copied().collect()
}

pub fn evict() {
    let Some(most) = limits::most_client_memory() else {
        return;
    };
    let mut counted: Vec<_> = hold(&CLIENTS).values().cloned().collect();
    counted.retain(|one| {
        let is_link = one.has(PRIMARY) || one.has(REPLICA);
        !is_link && !one.is_killed() && one.task.get().is_some()
    });
    let sizes = counted.iter().map(|one| {
        let [.., size] = one.find_sizes();
        size
    });
    let mut sizes: Vec<_> = sizes.zip(&counted).collect();
    sizes.sort_unstable_by_key(|(size, _)| *size);
    let mut total: usize = sizes.iter().map(|(size, _)| size).sum();
    sizes.retain(|(_, one)| !one.has(EXEMPT));
    while total > most
        && let Some((size, one)) = sizes.pop()
    {
        total -= size;
        one.kill();
        counts::add(EVICTED_CLIENTS, 1);
    }
}

pub fn is_first_end(queued: &Queued) -> bool {
    queued[2].swap(1, Relaxed) == 0
}

pub fn end_slow() {
    if limits::is_output_chosen() {
        let clients = hold(&CLIENTS);
        let others = clients.values();
        let others = others.filter(|one| !one.is_killed() && !one.has(PRIMARY));
        for one in others.filter(|one| one.is_too_slow()) {
            one.kill();
            counts::add(TOO_SLOW, 1);
        }
    }
}

pub fn note_largest(second: u64) {
    let mut largest = [0; 2];
    for one in hold(&CLIENTS).values() {
        let [unread, free, .., outside, _] = one.find_sizes();
        largest = [largest[0].max(unread + free), largest[1].max(outside)];
    }
    hold(&LARGEST)[second as usize % RECENT] = largest;
}

pub fn recent_largest() -> [usize; 2] {
    let largest = hold(&LARGEST);
    [0, 1].map(|kind| largest.iter().map(|sizes| sizes[kind]).fold(0, usize::max))
}

pub fn end_idle() {
    let seconds = SETTINGS[IDLE_TIME].get() as u64;
    if seconds > 0 {
        let clients = hold(&CLIENTS);
        let idle = clients.values().filter(|one| one.is_idle_for(seconds));
        idle.for_each(|one| drop(one.kill()));
    }
}

pub fn check(subcommand: &[u8], count: usize) -> Result<&'static str, Vec<u8>> {
    let mut known = SUBCOMMANDS.iter();
    match known.find(|(name, _)| subcommand.eq_ignore_ascii_case(name.as_bytes())) {
        Some((name, expected)) if *expected == count => Ok(name),
        Some((name @ ("capa" | "tracking" | "list" | "kill" | "pause" | "unblock"), least))
            if *least < count =>
        {
            Ok(name)
        }
        Some((name, _)) => {
            let error = format!("-ERR wrong number of arguments for 'client|{name}' command\r\n");
            Err(error.into_bytes())
        }
        None => {
            let shown = shorten(subcommand, ERROR_LIMIT);
            let end = b"'. Try CLIENT HELP.\r\n";
            Err([b"-ERR unknown subcommand '", &*shown, end].concat())
        }
    }
}

pub fn is_reply(name: &[u8], request: &[Key]) -> bool {
    let subcommand = request.get(1).filter(|_| name == b"CLIENT");
    subcommand.is_some_and(|subcommand| check(subcommand, request.len()) == Ok("reply"))
}

pub fn run(request: &[Key], client: &mut Client, replies: &mut Vec<u8>) -> Option<()> {
    let changed = match check(&request[1], request.len()) {
        Ok("getname") => {
            let name = client.name();
            if name.is_empty() {
                missing(client.protocol, replies);
                return Some(());
            }
            return bulk(&name, replies);
        }
        Ok("help") => return help::write(b"CLIENT", replies),
        Ok("id") => {
            replies.extend(format!(":{}\r\n", client.id).into_bytes());
            return Some(());
        }
        Ok("info") => {
            return show_with_own(slice::from_ref(&client.listed), client, replies);
        }
        Ok("list") => match Filters::read(&request[2..], client.id, false) {
            Ok(filters) => return show_with_own(&filters.find(), client, replies),
            Err(error) => Err(error),
        },
        Ok("kill") => {
            replies.extend(kill(&request[2..], client).unwrap_or_else(|error| error));
            let end = client.listed.is_killed().then_some(replies.len());
            client.last_reply = client.last_reply.or(end);
            return Some(());
        }
        Ok("setname") => match check_client_name(&request[2]) {
            Ok(()) => {
                client.change(client.protocol, Some(&request[2]));
                Ok(())
            }
            Err(error) => Err(error.into()),
        },
        Ok("setinfo") => check_information(&request[2], &request[3])
            .map(|place| hold(&client.listed.names)[place].clone_from(&request[3])),
        Ok("tracking") => tracking::change(&request[2..], client),
        Ok("caching") => tracking::choose(&request[2], client),
        Ok("getredir") => {
            tracking::show_redirection(client, replies);
            return Some(());
        }
        Ok("trackinginfo") => return tracking::describe(client, replies),
        Ok("capa") => {
            let mut options = request[2..].iter();
            if options.any(|option| option.eq_ignore_ascii_case(b"REDIRECT")) {
                client.listed.can_redirect.store(true, Relaxed);
            }
            Ok(())
        }
        Ok("import-source") => importing::change_source(client, &request[2]),
        Ok("reply") => client.change_replying(&request[2]),
        Ok("pause") => {
            client.has_paused = true;
            pause::start(&request[2..]).map_err(Into::into)
        }
        Ok("unblock") => {
            replies.extend(unblock(&request[2..]).unwrap_or_else(Into::into));
            return Some(());
        }
        Ok("unpause") => {
            pause::end();
            Ok(())
        }
        Ok("no-touch") => check_switch(&request[2])
            .map(|()| client.leaves_idle_time = request[2].eq_ignore_ascii_case(b"ON")),
        Ok(_) => check_switch(&request[2]).map(|()| {
            let is_exempt = request[2].eq_ignore_ascii_case(b"ON");
            client.listed.set(EXEMPT, is_exempt);
        }),
        Err(error) => Err(error),
    };
    match changed {
        Ok(()) => replies.extend(b"+OK\r\n"),
        Err(error) => replies.extend(error),
    }
    Some(())
}

fn unblock(words: &[Key]) -> Result<Vec<u8>, &'static str> {
    let reason = words.get(1).filter(|_| words.len() == 2);
    let is_error = match reason.map(|reason| reason.to_ascii_uppercase()) {
        None => false,
        Some(reason) if reason == b"TIMEOUT" => false,
        Some(reason) if reason == b"ERROR" => true,
        _ => return Err(WRONG_REASON),
    };
    let id = parse_number(&words[0], i64::MIN..=i64::MAX).ok_or(NOT_AN_ID)?;
    let found = hold(&CLIENTS).get(&(id as u64)).cloned();
    let is_unblocked = found.is_some_and(|client| client.unblock(is_error));
    Ok(format!(":{}\r\n", u8::from(is_unblocked)).into())
}

fn kill(words: &[Key], client: &mut Client) -> Result<Vec<u8>, Vec<u8>> {
    let mut old_words = [Key::from(*b"ADDR"), Key::default()];
    let is_old = words.len() == 1;
    old_words[1].clone_from(&words[0]);
    let words = [words, &old_words][usize::from(is_old)];
    let filters = Filters::read(words, client.id, !is_old)?;
    let mut found = filters.find();
    found.retain(|one| one.task.get().is_some());
    end(&found, client);
    if is_old {
        let reply = [NO_CLIENT, "+OK\r\n"][usize::from(!found.is_empty())];
        return Ok(reply.into());
    }
    Ok(format!(":{}\r\n", found.len()).into())
}

pub fn end_of_user(name: &[u8], is_ended: impl Fn(u64) -> bool, client: &mut Client) {
    let mut found: Vec<_> = hold(&CLIENTS).values().cloned().collect();
    found.retain(|one| **hold(&one.user) == *name && one.task.get().is_some() && is_ended(one.id));
    end(&found, client);
}

fn end(found: &[Arc<Listed>], client: &mut Client) {
    let found = found.iter().filter(|one| !one.is_protected.load(Relaxed));
    let found: Vec<_> = found.collect();
    for one in &found {
        hold(&CLIENTS).remove(&one.id);
    }
    let (own, others): (Vec<_>, Vec<_>) = found.into_iter().partition(|one| one.id == client.id);
    own.iter()
        .for_each(|own| own.is_killed.store(true, Relaxed));
    let tasks = others.iter().filter_map(|other| other.kill());
    client.killed.get_or_insert_default().extend(tasks);
}

fn show_with_own(clients: &[Arc<Listed>], client: &Client, replies: &mut Vec<u8>) -> Option<()> {
    client.listed.note(ROOM, replies.capacity());
    show(clients, client.protocol, replies)
}

fn show(clients: &[Arc<Listed>], protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let mut text = String::new();
    for client in clients {
        writeln!(text, "{}", client.describe()).ok()?;
    }
    show_text(&text, protocol, replies)
}

fn check_information(option: &[u8], value: &[u8]) -> Result<usize, Vec<u8>> {
    let shown = shorten(option, option.len());
    let place = match &*option.to_ascii_uppercase() {
        b"LIB-NAME" => 1,
        b"LIB-VER" => 2,
        _ => return Err([b"-ERR Unrecognized option '", &*shown, b"'\r\n"].concat()),
    };
    check_client_name(value).map_err(|_| {
        let end = b" cannot contain spaces, newlines or special characters.\r\n";
        [b"-ERR ", &*shown, end].concat()
    })?;
    Ok(place)
}

fn check_switch(value: &[u8]) -> Result<(), Vec<u8>> {
    let is_switch = value.eq_ignore_ascii_case(b"ON") || value.eq_ignore_ascii_case(b"OFF");
    is_switch.then_some(()).ok_or(SYNTAX_ERROR.into())
}
