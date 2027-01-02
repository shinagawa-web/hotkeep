use std::cell::Cell;
use std::collections::BTreeMap;
use std::io::{self, ErrorKind, Write};
use std::ops::Range;
use std::os::fd::AsFd;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU16, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::task::Poll;
use std::time::{Duration, Instant};
use std::{future::poll_fn, mem};

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::TcpStream;
use tokio::net::tcp::WriteHalf;
use tokio::sync::Notify;
use tokio::sync::futures::Notified;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot::{self, Receiver};
use tokio::task::{AbortHandle, yield_now};
use tokio::time::{sleep, timeout};

use crate::blocking::Caller;
use crate::clients::{Client, PRIMARY as FROM_PRIMARY, Queued, REPLICA, is_first_end};
use crate::copies::Copy;
use crate::counts::{self, Input, TOO_SLOW, UNEXPECTED, WHOLE_SYNCS};
use crate::measures::{FEWEST_REPLICAS, LINK_TIME, MOST_LAG, PRIORITY, REPLICA_PORT, SETTINGS};
use crate::parts::PART_OF_GROUP;
use crate::reader::Reader;
use crate::valkey_link::measure;
use crate::writer::Writer;
use crate::{
    BULK_EXTRA, Item, Key, Locks, NEVER, Outcome, PIECE, REQUEST_LIMIT, Result, SHARDS, Table,
    Transaction, View, backlog, blocking, bulk, bulks, cluster, commands, database_count, failover,
    find_shard, functions, hash_key, hold, importing, keys, limits, log_file, make_room, measures,
    now, operating, parse_number, pause, random, read_buffered, read_line, read_request, room,
    saving, send, shard_count, slot_stats, source, valkey_copy, valkey_feed, valkey_words, values,
    write_integer,
};

const REPLICAS_THERE: u8 = 1;
const SAVE_FAILED: u8 = 2;
const LOADING: u8 = 4;
const NOT_LOADED: &str = "-LOADING Valkey is loading the dataset in memory\r\n";
const READ_ONLY: &str = "-READONLY You can't write against a read only replica.\r\n";
pub const STALE: &str = "-MASTERDOWN Link with MASTER is down and replica-serve-stale-data \
    is set to 'no'.\r\n";
const TOO_FEW: &str = "-NOREPLICAS Not enough good replicas to write.\r\n";
const NOT_IN_CLUSTER: &str = "-ERR REPLICAOF not allowed in cluster mode.\r\n";
const FAILING_OVER: &str = "-ERR REPLICAOF not allowed while failing over.\r\n";
const NO_LINK: &str = "-NOMASTERLINK This replica has no whole copy yet.\r\n";
const NO_COMMAND: &[u8] = b"-ERR unknown command";
const SAME_PRIMARY: &str = "+OK Already connected to specified master\r\n";
const BAD_PORT: &str = "-ERR Invalid master port\r\n";
const NO_WAIT: &str = "-ERR WAIT cannot be used with replica instances. \
    Writes to a replica are not sent on, so that there is nothing to wait for.\r\n";
pub const NOT_APPLIED: &str = "not applied";
pub const LOGIN_SETTINGS: [&str; 4] = ["masteruser", "primaryuser", "masterauth", "primaryauth"];
const WITH_WHOLE_VALUES: [&[u8]; 4] = [b"SET", b"MSET", b"RESTORE", b"FUNCTION"];
const APPLIED_TOGETHER: u64 = 4 * PIECE as u64;
pub const POSITION_PAUSE: Duration = Duration::from_secs(1);
const RETRY_PAUSE: Duration = Duration::from_millis(100);
const COPY_AGAIN_PAUSE: Duration = Duration::from_secs(1);
const CONFIRM_LIMIT: u64 = 16 * 1024 * 1024;
const QUIET_PAUSE: Duration = Duration::from_millis(2);
const CATCH_UP_LIMIT: Duration = Duration::from_secs(1);

pub static PORT: AtomicU16 = AtomicU16::new(0);
static NAME: LazyLock<String> = LazyLock::new(new_name);
static ARE_THERE: AtomicBool = AtomicBool::new(false);
static WERE_THERE: AtomicBool = AtomicBool::new(false);
// Whether writes may have to be refused or sent on, so that the short way is not enough.
static NOTED: AtomicU8 = AtomicU8::new(0);
static POSITION: AtomicU64 = AtomicU64::new(0);
static REPLICAS: Mutex<BTreeMap<u64, Replica>> = Mutex::new(BTreeMap::new());
pub static CONFIRMED: Notify = Notify::const_new();
static ROUND: AtomicU64 = AtomicU64::new(0);
static LAST_ROUND: AtomicU64 = AtomicU64::new(0);
static PRIMARY: Mutex<Option<Primary>> = Mutex::new(None);
static ANNOUNCED_HOST: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static LOGIN: Mutex<[Vec<u8>; 2]> = Mutex::new([const { Vec::new() }; 2]);
static ASKED: Notify = Notify::const_new();
static CAUGHT_UP: Notify = Notify::const_new();
static IS_ASKED: AtomicBool = AtomicBool::new(false);
static FAILED: AtomicU64 = AtomicU64::new(0);
static COPY_TIME: AtomicI64 = AtomicI64::new(-1);
static SHOWN: Mutex<Vec<Key>> = Mutex::new(Vec::new());

thread_local! {
    static IS_APPLYING: Cell<bool> = const { Cell::new(false) };
}

pub type Address = (String, u16);

struct Message {
    position: u64,
    databases: Option<[usize; 2]>,
    bytes: Vec<u8>,
}

pub struct Replica {
    host: String,
    port: String,
    queue: UnboundedSender<Arc<Message>>,
    waiting: Arc<Queued>,
    confirmed: Arc<AtomicU64>,
    heard: Arc<AtomicI64>,
    is_copied: Arc<AtomicBool>,
    task: Arc<OnceLock<AbortHandle>>,
}

struct Feed {
    id: u64,
    queue: UnboundedReceiver<Arc<Message>>,
    waiting: Arc<Queued>,
    confirmed: Arc<AtomicU64>,
    heard: Arc<AtomicI64>,
    is_copied: Arc<AtomicBool>,
    position: u64,
    database: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Connect,
    Connecting,
    Handshake,
    Sync,
    Connected,
}

struct Primary {
    host: String,
    port: u16,
    round: u64,
    name: String,
    position: u64,
    state: State,
    changed: Option<Instant>,
    is_whole: bool,
    started: i64,
    progress: Option<Progress>,
    task: AbortHandle,
}

struct Progress {
    start: Instant,
    heard: Instant,
    total: u64,
    read: u64,
}

pub struct Wait {
    count: usize,
    limit: Duration,
    position: u64,
    offset: u64,
    changed: Pin<Box<Notified<'static>>>,
    caller: Arc<Caller>,
    receiver: Receiver<Vec<u8>>,
}

#[derive(Default)]
pub struct Changes {
    bytes: Vec<u8>,
    count: usize,
    databases: Option<[usize; 2]>,
    texts: Vec<u8>,
    text_count: usize,
    for_valkey: Vec<Part>,
    slot: usize,
    pub is_apart: bool,
}

struct Part {
    place: Range<usize>,
    replaced: usize,
    bytes: Vec<u8>,
    count: usize,
}

pub struct Link<'a> {
    pub input: BufReader<Input<'a>>,
    pub output: WriteHalf<'a>,
    pub socket: std::net::TcpStream,
    pub client: Client,
    pub round: u64,
}

pub struct Arrived {
    changes: Transaction,
    shards: Vec<usize>,
    memory: u64,
    pub in_multi: bool,
}

impl Link<'_> {
    pub fn count_input(&mut self) {
        let waiting = self.input.buffer().len();
        self.input.get_mut().count_from_primary(waiting);
    }
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.count + self.text_count == 0
    }

    pub fn select(&mut self, database: usize) {
        let [first, last] = self.databases.unwrap_or([database; 2]);
        if last != database {
            self.write_texts();
            write_select(database, &mut self.bytes);
        }
        self.databases = Some([first, database]);
    }

    pub fn add_written(&mut self, mut request: Vec<u8>) {
        self.write_texts();
        self.count += 1;
        if self.bytes.is_empty() {
            self.bytes = request;
        } else {
            self.bytes.append(&mut request);
        }
    }

    pub fn add(&mut self, words: &[&[u8]]) {
        self.write_texts();
        self.count += 1;
        write_request(words, &mut self.bytes);
    }

    pub fn add_both(&mut self, mut for_valkey: Changes, add: impl FnOnce(&mut Changes)) {
        self.write_texts();
        let (start, count) = (self.bytes.len(), self.count);
        add(self);
        self.write_texts();
        for_valkey.write_texts();
        self.for_valkey.push(Part {
            place: start..self.bytes.len(),
            replaced: self.count - count,
            bytes: for_valkey.bytes,
            count: for_valkey.count,
        });
    }

    pub fn append(&mut self, mut other: Changes) {
        self.write_texts();
        other.write_texts();
        self.count += other.count;
        self.bytes.append(&mut other.bytes);
    }

    fn add_text(&mut self, key: &[u8], text: &[u8]) {
        bulk(key, &mut self.texts);
        bulk(text, &mut self.texts);
        self.text_count += 1;
        if self.texts.len() >= PIECE {
            self.write_texts();
        }
    }

    fn write_texts(&mut self) {
        if self.text_count > 0 {
            let name = [&b"MSET"[..], b"SET"][usize::from(self.text_count == 1)];
            write_integer(b'*', 1 + 2 * self.text_count as i64, &mut self.bytes);
            bulk(name, &mut self.bytes);
            self.bytes.append(&mut self.texts);
            self.text_count = 0;
            self.count += 1;
        }
    }

    pub fn put_text(&mut self, item: &Item, text: &[u8]) {
        match end(item) {
            0 => self.add_text(item.key(), text),
            expiry => {
                let expiry = expiry.to_string();
                self.add(&[b"SET", item.key(), text, b"PXAT", expiry.as_bytes()]);
            }
        }
    }

    pub fn put(&mut self, item: &Item) {
        match item.value() {
            View::Text(text) => self.put_text(item, text),
            value => {
                let (expiry, value) = (end(item).to_string(), values::to_bytes(value));
                let words = [b"RESTORE", item.key(), expiry.as_bytes(), &value];
                self.add(&[&words[..], &[b"ABSTTL", b"REPLACE"]].concat());
            }
        }
    }

    fn put_changed(&mut self, item: &Item) {
        if backlog::is_on() && valkey_words::has_own_form(item) {
            self.add_both(valkey_words::put(item), |changes| changes.put(item));
        } else {
            self.put(item);
        }
    }

    fn remove(&mut self, key: &[u8], is_deleted: bool) {
        if backlog::is_on() && !is_deleted {
            let mut for_valkey = Changes::default();
            for_valkey.add(&[b"UNLINK", key]);
            self.add_both(for_valkey, |changes| changes.add(&[b"DEL", key]));
        } else {
            self.add(&[b"DEL", key]);
        }
    }

    pub fn collect_ended(&mut self, table: &mut Table) {
        if table.ended.is_empty() {
            return;
        }
        self.select(table.number / SHARDS);
        for (key, fields) in mem::take(&mut table.ended) {
            let fields = fields.iter().map(|field| &**field);
            let words: Vec<_> = [b"HDEL", &*key].into_iter().chain(fields).collect();
            self.add(&words);
        }
    }

    pub fn collect(&mut self, table: &mut Table) {
        self.slot = table.number % SHARDS;
        self.collect_ended(table);
        if table.dirty.is_empty() {
            return;
        }
        let dirty = mem::take(&mut table.dirty);
        let deleted = mem::take(&mut table.deleted);
        self.select(table.number / SHARDS);
        for key in dirty {
            match table.find(hash_key(&key), &key) {
                Some(position) => self.put_changed(&table.rows.items[position]),
                None => self.remove(&key, deleted.contains(&key)),
            }
        }
    }

    fn take_for_valkey(&mut self) -> Vec<u8> {
        let parts = mem::take(&mut self.for_valkey);
        let replaced: usize = parts.iter().map(|part| part.replaced).sum();
        let mut changes = Changes {
            count: self.count - replaced,
            ..Changes::default()
        };
        let mut start = 0;
        for mut part in parts {
            changes.bytes.extend(&self.bytes[start..part.place.start]);
            changes.bytes.append(&mut part.bytes);
            changes.count += part.count;
            start = part.place.end;
        }
        changes.bytes.extend(&self.bytes[start..]);
        if changes.count > 1 && !self.is_apart {
            changes.join();
        }
        changes.bytes
    }

    fn join(&mut self) {
        let mut bytes = Vec::with_capacity(self.bytes.len());
        write_request(&[b"MULTI"], &mut bytes);
        bytes.append(&mut self.bytes);
        write_request(&[b"EXEC"], &mut bytes);
        self.bytes = bytes;
    }

    pub fn send(&mut self) {
        self.write_texts();
        let databases = self.databases.take();
        if self.count > 0 {
            let has_other_form = !self.for_valkey.is_empty();
            let for_valkey = has_other_form.then(|| self.take_for_valkey());
            if self.count > 1 {
                self.join();
            }
            self.count = 0;
            let bytes = mem::take(&mut self.bytes);
            if is_following() && !is_applying() && changes_alone() {
                return;
            }
            let sent = send_to_all(bytes, for_valkey, databases);
            if measures::counts_slots() {
                slot_stats::add(slot_stats::SENT, self.slot, sent as u64);
            }
        }
    }
}

impl Replica {
    fn has_all(&self, position: u64) -> bool {
        self.is_copied.load(Relaxed) && self.confirmed.load(Relaxed) >= position
    }

    fn address(&self) -> Address {
        (self.host.clone(), self.port.parse().unwrap_or_default())
    }
}

impl Drop for Replica {
    fn drop(&mut self) {
        self.task.get().inspect(|task| task.abort());
    }
}

impl Progress {
    fn new() -> Progress {
        Progress {
            start: Instant::now(),
            heard: Instant::now(),
            total: 0,
            read: 0,
        }
    }

    fn left(&self) -> u64 {
        self.total.saturating_sub(self.read)
    }

    fn percent(&self) -> String {
        let percent = self.read as f64 * 100.0 / self.total.max(1) as f64;
        format!("{:.2}", percent * f64::from(u8::from(self.total > 0)))
    }

    fn describe(&self) -> [String; 5] {
        [
            format!("master_sync_total_bytes:{}", self.total),
            format!("master_sync_read_bytes:{}", self.read),
            format!("master_sync_left_bytes:{}", self.left()),
            format!("master_sync_perc:{}", self.percent()),
            format!(
                "master_sync_last_io_seconds_ago:{}",
                self.heard.elapsed().as_secs()
            ),
        ]
    }

    fn describe_loading(&self, started: i64) -> Vec<String> {
        let mut lines = vec![
            format!("loading_start_time:{started}"),
            format!("loading_total_bytes:{}", self.total),
            format!("loading_loaded_bytes:{}", self.read),
        ];
        if self.total > 0 {
            let spent = self.start.elapsed().as_secs_f64();
            let left = spent * self.left() as f64 / self.read.max(1) as f64;
            lines.push(format!("loading_loaded_perc:{}", self.percent()));
            lines.push(format!("loading_eta_seconds:{}", left as u64));
        }
        lines
    }
}

impl Primary {
    fn is_linked(&self) -> bool {
        self.state == State::Connected
    }

    fn end_link(&mut self) {
        if self.is_linked() {
            self.changed = Some(Instant::now());
        }
        self.state = State::Connect;
        self.progress = None;
        note_loading(false);
    }

    fn describe(&self) -> Vec<String> {
        let is_linked = self.is_linked();
        let link = ["down", "up"][usize::from(is_linked)];
        let seconds = self
            .changed
            .map(|changed| changed.elapsed().as_secs() as i64);
        let seconds = seconds.unwrap_or(-1);
        let heard = if is_linked { seconds } else { -1 };
        let is_copying = u8::from(self.state == State::Sync);
        let mut lines = vec![
            "role:slave".into(),
            format!("master_host:{}", self.host),
            format!("master_port:{}", self.port),
            format!("master_link_status:{link}"),
            format!("master_last_io_seconds_ago:{heard}"),
            format!(
                "last_successful_sync_duration_ms:{}",
                COPY_TIME.load(Relaxed)
            ),
            format!("master_sync_in_progress:{is_copying}"),
            format!("slave_read_repl_offset:{}", self.position),
            format!("slave_repl_offset:{}", self.position),
        ];
        lines.extend(self.progress.iter().flat_map(Progress::describe));
        if !is_linked {
            lines.push(format!("master_link_down_since_seconds:{seconds}"));
        }
        lines.push(format!("slave_priority:{}", SETTINGS[PRIORITY].get()));
        let is_read_only = u8::from(cluster::READS_ONLY.is_on());
        lines.push(format!("slave_read_only:{is_read_only}"));
        let is_announced = u8::from(cluster::IS_ANNOUNCED.is_on());
        lines.push(format!("replica_announced:{is_announced}"));
        lines
    }
}

impl Drop for Primary {
    fn drop(&mut self) {
        self.task.abort();
        CAUGHT_UP.notify_waiters();
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        change_replicas(|replicas| replicas.remove(&self.id));
    }
}

impl Feed {
    fn new(id: u64, host: String, port: &[u8], task: Arc<OnceLock<AbortHandle>>) -> Feed {
        let (sender, queue) = unbounded_channel();
        let mut feed = Feed {
            id,
            queue,
            waiting: Arc::default(),
            confirmed: Arc::default(),
            heard: Arc::default(),
            is_copied: Arc::default(),
            position: 0,
            database: 0,
        };
        let replica = Replica {
            host,
            port: String::from_utf8_lossy(port).into(),
            queue: sender,
            waiting: feed.waiting.clone(),
            confirmed: feed.confirmed.clone(),
            heard: feed.heard.clone(),
            is_copied: feed.is_copied.clone(),
            task,
        };
        note_there();
        change_replicas(|replicas| {
            feed.position = POSITION.fetch_max(1, Relaxed).max(1);
            replicas.insert(id, replica)
        });
        feed
    }

    fn add(&mut self, databases: Option<[usize; 2]>, added: &[u8], bytes: &mut Vec<u8>) {
        if let Some([first, last]) = databases {
            if first != self.database {
                write_select(first, bytes);
            }
            self.database = last;
        }
        bytes.extend(added);
    }

    fn add_message(&mut self, message: &Message, bytes: &mut Vec<u8>) {
        self.waiting[0].fetch_sub(1, Relaxed);
        self.waiting[1].fetch_sub(message.bytes.len(), Relaxed);
        self.position = message.position;
        self.add(message.databases, &message.bytes, bytes);
    }

    fn take(&mut self, mut count: usize, bytes: &mut Vec<u8>) -> usize {
        while count > 0
            && bytes.len() < PIECE
            && let Ok(message) = self.queue.try_recv()
        {
            self.add_message(&message, bytes);
            count -= 1;
        }
        count
    }

    fn copy(&self, shard: usize) -> Option<(usize, Changes)> {
        let mut held = Locks::default();
        let numbers = (0..database_count()).map(|database| database * SHARDS + shard);
        keys::lock_tables(numbers.collect(), &mut held)?;
        (!self.queue.is_closed()).then_some(())?;
        let mut changes = Changes::default();
        for table in held.tables.values() {
            changes.select(table.number / SHARDS);
            table.rows.items.iter().for_each(|item| changes.put(item));
        }
        changes.write_texts();
        Some((self.queue.len(), changes))
    }

    async fn write_copy(
        &mut self,
        shard: usize,
        bytes: &mut Vec<u8>,
        output: &mut Writer<'_>,
    ) -> io::Result<()> {
        let (mut earlier, copied) = self.copy(shard).ok_or(ErrorKind::Other)?;
        loop {
            earlier = self.take(earlier, bytes);
            if earlier == 0 {
                self.add(copied.databases, &copied.bytes, bytes);
            }
            send(output, bytes).await?;
            yield_now().await;
            if earlier == 0 {
                return Ok(());
            }
        }
    }

    async fn write(mut self, output: &mut Writer<'_>) -> io::Result<()> {
        output.is_to_replica = true;
        let mut bytes = Vec::new();
        write_select(self.database, &mut bytes);
        write_request(&[b"FLUSHALL"], &mut bytes);
        let dump = functions::dump().ok_or(ErrorKind::Other)?;
        write_request(&[b"FUNCTION", b"RESTORE", &dump, b"FLUSH"], &mut bytes);
        for shard in 0..shard_count() {
            self.write_copy(shard, &mut bytes, output).await?;
        }
        self.is_copied.store(true, Relaxed);
        loop {
            let position = self.position.to_string();
            let words = [b"POSITION", position.as_bytes(), NAME.as_bytes()];
            write_request(&words, &mut bytes);
            send(output, &mut bytes).await?;
            let next = timeout(POSITION_PAUSE, self.queue.recv()).await;
            if let Ok(Some(message)) = next {
                self.add_message(&message, &mut bytes);
                yield_now().await;
            }
            self.take(usize::MAX, &mut bytes);
        }
    }
}

pub fn end(item: &Item) -> i64 {
    match item.expiry() {
        NEVER => 0,
        expiry => expiry.max(1),
    }
}

pub fn new_name() -> String {
    format!("{:016x}{:016x}{:08x}", random(), random(), random() as u32)
}

pub fn write_request(words: &[&[u8]], bytes: &mut Vec<u8>) {
    let lengths = words.iter().map(|word| word.len() + BULK_EXTRA);
    bytes.reserve(BULK_EXTRA + lengths.sum::<usize>());
    bulks('*', words.len(), words.iter(), bytes);
}

pub fn write_select(database: usize, bytes: &mut Vec<u8>) {
    write_request(&[b"SELECT", database.to_string().as_bytes()], bytes);
}

pub fn change_replicas<T>(change: impl FnOnce(&mut BTreeMap<u64, Replica>) -> T) -> Option<T> {
    let mut replicas = REPLICAS.lock().ok()?;
    let result = change(&mut replicas);
    ARE_THERE.store(!replicas.is_empty() || backlog::is_on(), Relaxed);
    Some(result)
}

fn send_to_all(
    bytes: Vec<u8>,
    for_valkey: Option<Vec<u8>>,
    databases: Option<[usize; 2]>,
) -> usize {
    let length = bytes.len();
    let sent = change_replicas(|replicas| {
        let mut sent = 0;
        if backlog::is_on() {
            let bytes = for_valkey.as_ref().unwrap_or(&bytes);
            backlog::add(databases, bytes);
            sent = bytes.len() * valkey_feed::count_followers();
        }
        let position = POSITION.fetch_add(length as u64, Relaxed) + length as u64;
        let message = Arc::new(Message {
            position,
            databases,
            bytes,
        });
        let most = limits::most_waiting(limits::OF_REPLICA);
        replicas.retain(|_, replica| {
            replica.waiting[0].fetch_add(1, Relaxed);
            let waiting = replica.waiting[1].fetch_add(length, Relaxed);
            let _ = replica.queue.send(message.clone());
            if waiting > most {
                counts::add(TOO_SLOW, is_first_end(&replica.waiting).into());
                replica.task.get().inspect(|task| task.abort());
            }
            waiting <= most
        });
        sent + length * replicas.len()
    });
    sent.unwrap_or_default()
}

pub fn are_connected() -> bool {
    !hold(&REPLICAS).is_empty()
}

pub fn are_there() -> bool {
    ARE_THERE.load(Relaxed)
}

pub fn are_all_of_valkey() -> bool {
    backlog::is_on() && hold(&REPLICAS).is_empty()
}

pub fn are_copied() -> bool {
    let replicas = hold(&REPLICAS);
    replicas
        .values()
        .all(|replica| replica.is_copied.load(Relaxed))
        && !valkey_feed::is_copying()
}

pub fn are_behind() -> bool {
    let position = position();
    let replicas = hold(&REPLICAS);
    replicas.values().any(|replica| {
        let is_same = replica.confirmed.load(Relaxed) >= position;
        replica.is_copied.load(Relaxed) & !is_same
    })
}

pub fn note_there() {
    WERE_THERE.store(true, Relaxed);
    NOTED.fetch_or(REPLICAS_THERE, Relaxed);
}

pub fn are_noted() -> bool {
    NOTED.load(Relaxed) != 0 || !cluster::SERVES_STALE.is_on()
}

fn needs_good() -> bool {
    [FEWEST_REPLICAS, MOST_LAG]
        .iter()
        .all(|setting| SETTINGS[*setting].get() > 0)
}

pub fn note_settings() {
    NOTED.fetch_or(REPLICAS_THERE * u8::from(needs_good()), Relaxed);
}

pub fn note_save(is_saved: bool) {
    note(SAVE_FAILED, !is_saved);
}

fn note_loading(is_loading: bool) {
    note(LOADING, is_loading);
}

fn note(what: u8, is_so: bool) {
    if is_so {
        NOTED.fetch_or(what, Relaxed);
    } else {
        NOTED.fetch_and(!what, Relaxed);
    }
}

fn is_loading() -> bool {
    NOTED.load(Relaxed) & LOADING != 0
}

pub fn describe_loading() -> Vec<String> {
    let primary = hold(&PRIMARY);
    let copying = primary
        .as_ref()
        .filter(|primary| primary.state == State::Sync && primary.started > 0);
    let is_loading = is_loading();
    let is_beside = copying.is_some() && !is_loading;
    let mut lines = vec![
        format!("loading:{}", u8::from(is_loading)),
        format!("async_loading:{}", u8::from(is_beside)),
    ];
    let progress = copying.and_then(|primary| Some((primary.started, primary.progress.as_ref()?)));
    let loading = progress.map(|(started, progress)| progress.describe_loading(started));
    lines.extend(loading.into_iter().flatten());
    lines
}

/// The replicas that have everything and have answered lately.
fn count_good() -> usize {
    let first = now() - 1000 * SETTINGS[MOST_LAG].get();
    let replicas = hold(&REPLICAS);
    let good = replicas
        .values()
        .filter(|replica| replica.is_copied.load(Relaxed) && replica.heard.load(Relaxed) >= first);
    good.count() + valkey_feed::count_good(first)
}

/// Why no client may write now.
pub fn find_refusal() -> Option<&'static str> {
    if is_following() {
        return (!takes_writes()).then_some(READ_ONLY);
    }
    let is_short = needs_good() && (count_good() as i64) < SETTINGS[FEWEST_REPLICAS].get();
    saving::find_refusal().or(is_short.then_some(TOO_FEW))
}

pub fn is_stale() -> bool {
    !cluster::SERVES_STALE.is_on()
        && !is_applying()
        && hold(&PRIMARY)
            .as_ref()
            .is_some_and(|primary| !primary.is_linked())
}

pub fn find_stale_refusal(name: &[u8], request: &[Key]) -> Option<&'static str> {
    let is_refused = |state| !commands::runs_when(state, name, request);
    let stale = (is_stale() && is_refused("stale")).then_some(STALE);
    let is_loading = is_loading() && !is_applying() && is_refused("loading");
    stale.or(is_loading.then_some(NOT_LOADED))
}

pub fn were_there() -> bool {
    WERE_THERE.load(Relaxed)
}

pub fn position() -> u64 {
    POSITION.load(Relaxed)
}

pub fn leaves_ended() -> bool {
    is_following() || pause::is_on() || importing::is_on()
}

pub fn is_following() -> bool {
    ROUND.load(Relaxed) != 0
}

fn changes_alone() -> bool {
    takes_writes() || !cluster::IGNORES_LIMIT.is_on()
}

pub fn takes_writes() -> bool {
    !is_following() || !cluster::READS_ONLY.is_on()
}

pub fn is_applying() -> bool {
    IS_APPLYING.get()
}

pub fn note_reply(name: &[u8], reply: &[u8]) -> Option<()> {
    if !reply.starts_with(b"-") {
        return Some(());
    }
    FAILED.fetch_add(1, Relaxed);
    counts::add(UNEXPECTED, 1);
    show_failed(name);
    (!WITH_WHOLE_VALUES.contains(&name)).then_some(())
}

pub fn show_failed(name: &[u8]) {
    let name = String::from_utf8_lossy(name);
    show_once(&format!("the replica could not apply a command: {name}"));
}

pub fn show_once(text: &str) {
    let mut shown = hold(&SHOWN);
    if log_file::takes(log_file::WARNING) && !shown.iter().any(|other| **other == *text.as_bytes())
    {
        shown.push(text.as_bytes().into());
        let line = format!("hotkeep: {text}\n");
        let _ = io::stderr().write_all(line.as_bytes());
    }
}

pub fn sees_ended() -> bool {
    is_applying() || importing::sees_ended()
}

pub fn field_time() -> i64 {
    if sees_ended() { NEVER } else { now() }
}

pub fn is_current(round: u64) -> bool {
    ROUND.load(Relaxed) == round
}

pub fn send_all_away() {
    drop(change_replicas(|replicas| {
        backlog::turn_off();
        mem::take(replicas)
    }));
}

pub fn publish(name: &[u8], channel: &[u8], text: &[u8]) {
    if are_there() {
        let mut changes = Changes::default();
        changes.add(&[name, channel, text]);
        changes.send();
    }
}

pub fn link_limit() -> Duration {
    Duration::from_secs(1 + SETTINGS[LINK_TIME].get() as u64)
}

pub async fn end_when_silent<T>(find_heard: impl Fn() -> Option<i64>) -> io::Result<T> {
    let (mut last, mut since) = (None, Instant::now());
    while since.elapsed() < link_limit() {
        sleep(POSITION_PAUSE).await;
        let heard = find_heard();
        if heard.is_none() || heard != last {
            (last, since) = (heard, Instant::now());
        }
    }
    Err(ErrorKind::TimedOut.into())
}

pub async fn first_of<T>(one: impl Future<Output = T>, other: impl Future<Output = T>) -> T {
    let (mut one, mut other) = (pin!(one), pin!(other));
    poll_fn(|context| match one.as_mut().poll(context) {
        Poll::Pending => other.as_mut().poll(context),
        ready => ready,
    })
    .await
}

pub fn accept(place: &[Key], client: &mut Client, replies: &mut Vec<u8>) -> Option<()> {
    let primary = PRIMARY.lock().ok()?;
    let is_whole = primary.as_ref().is_none_or(Primary::is_linked);
    client.follower = is_whole.then(|| place.to_vec());
    replies.extend([NO_LINK, "+OK\r\n"][usize::from(is_whole)].as_bytes());
    Some(())
}

pub fn has_whole(replies: &mut Vec<u8>) -> Option<bool> {
    let primary = PRIMARY.lock().ok()?;
    let is_whole = primary.as_ref().is_none_or(Primary::is_linked);
    replies.extend([NO_LINK, ""][usize::from(is_whole)].as_bytes());
    Some(is_whole)
}

pub fn choose_packets(stream: &TcpStream) {
    let _ = stream.set_nodelay(!cluster::GATHERS_CHANGES.is_on());
}

pub async fn feed(
    place: &[Key],
    client: &Client,
    input: &mut Reader<'_>,
    output: &mut Writer<'_>,
) -> Result<()> {
    let host = input.socket().peer_addr()?.ip().to_string();
    let announced = place
        .get(1)
        .map(|host| String::from_utf8_lossy(host).into());
    let host = announced.unwrap_or(host);
    client.listed.set(REPLICA, true);
    choose_packets(input.socket().as_ref());
    let feed = Feed::new(client.id, host, &place[0], client.task.clone());
    counts::add(WHOLE_SYNCS, 1);
    client.listed.note_messages(&feed.waiting);
    let (confirmed, heard) = (feed.confirmed.clone(), feed.heard.clone());
    let (is_copied, last) = (feed.is_copied.clone(), feed.heard.clone());
    let silent = end_when_silent(move || {
        let is_copied = is_copied.load(Relaxed);
        is_copied.then(|| last.load(Relaxed))
    });
    let reading = async {
        loop {
            let line = read_line(input, "").await?;
            let position = parse_number(&line, 0..=i64::MAX).ok_or(ErrorKind::InvalidData)?;
            confirmed.store(position as u64, Relaxed);
            heard.store(now(), Relaxed);
            CONFIRMED.notify_waiters();
        }
    };
    first_of(first_of(reading, silent), feed.write(output))
        .await
        .map_err(Into::into)
}

fn count_confirmed(position: u64, offset: u64) -> Option<usize> {
    let replicas = REPLICAS.lock().ok()?;
    let same = replicas
        .values()
        .filter(|replica| replica.has_all(position.max(1)));
    Some(same.count() + valkey_feed::count_confirmed(offset))
}

pub fn find_same(target: &Option<Address>, position: u64) -> Option<Address> {
    let replicas = REPLICAS.lock().ok()?;
    let same = replicas
        .values()
        .filter(|replica| replica.has_all(position));
    let mut addresses = same.map(Replica::address);
    addresses.find(|address| target.as_ref().is_none_or(|target| target == address))
}

pub async fn wait_until_same(target: &Option<Address>, position: u64) -> Address {
    loop {
        let confirmed = CONFIRMED.notified();
        if let Some(address) = find_same(target, position) {
            return address;
        }
        confirmed.await;
    }
}

impl Wait {
    fn read(count: &[u8], time: &[u8], position: u64) -> Outcome<Wait> {
        let changed = Box::pin(blocking::changed_role());
        (!is_following()).then_some(()).ok_or(NO_WAIT)?;
        let count = operating::read_wait_count(count)?;
        let time = operating::read_wait_time(time)?;
        let limit = Some(time as u64).filter(|time| *time > 0);
        let (sender, receiver) = oneshot::channel();
        Ok(Wait {
            count,
            limit: limit.map_or(Duration::MAX, Duration::from_millis),
            position,
            offset: backlog::last().filter(|_| position > 0).unwrap_or(0),
            changed,
            caller: Arc::new(Mutex::new(Some(sender))),
            receiver,
        })
    }

    pub async fn run(
        mut self,
        input: &mut Reader<'_>,
        output: &mut Writer<'_>,
        replies: &mut Vec<u8>,
    ) -> io::Result<()> {
        send(output, replies).await?;
        let waiting = async {
            loop {
                let confirmed = CONFIRMED.notified();
                if count_confirmed(self.position, self.offset) >= Some(self.count) {
                    return Ok(None);
                }
                confirmed.await;
            }
        };
        let closing = async { Err(blocking::notice_close(input.socket()).await) };
        let changing = async {
            self.changed.await;
            Ok(Some(blocking::ROLE_CHANGED.into()))
        };
        let released = async { Ok((&mut self.receiver).await.ok()) };
        let ends = first_of(first_of(waiting, closing), first_of(changing, released));
        let told = timeout(self.limit, ends).await.unwrap_or(Ok(None))?;
        hold(&self.caller).take();
        if let Some(reply) = told.or_else(|| self.receiver.try_recv().ok()) {
            return replies.write_all(&reply);
        }
        let count = count_confirmed(self.position, self.offset).unwrap_or_default();
        write!(replies, ":{count}\r\n")
    }
}

pub fn wait(
    count: &[u8],
    time: &[u8],
    client: &mut Client,
    held: &Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match Wait::read(count, time, client.written) {
        Ok(wait) => {
            let count = count_confirmed(wait.position, wait.offset)?;
            if held.in_multi || count >= wait.count {
                write!(replies, ":{count}\r\n").ok()?;
            } else {
                client.listed.note_caller(&wait.caller);
                backlog::ask_for_offsets();
                client.wait = Some(wait);
            }
        }
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

pub fn announce_host(host: Vec<u8>) {
    *hold(&ANNOUNCED_HOST) = host;
}

pub fn announced_host() -> Vec<u8> {
    hold(&ANNOUNCED_HOST).clone()
}

fn announced_port() -> String {
    match SETTINGS[REPLICA_PORT].get() {
        0 => PORT.load(Relaxed).to_string(),
        port => port.to_string(),
    }
}

pub fn set_login(name: &str, value: &[u8]) {
    let place = LOGIN_SETTINGS.iter().position(|known| *known == name);
    place.inspect(|place| hold(&LOGIN)[place / 2] = value.to_vec());
}

pub fn login() -> [Vec<u8>; 2] {
    hold(&LOGIN).clone()
}

pub fn show_user() -> String {
    String::from_utf8_lossy(&hold(&LOGIN)[0]).into()
}

pub fn list_login() -> Vec<Vec<u8>> {
    let [user, password] = hold(&LOGIN).clone();
    let own = hold(&crate::PASSWORD).clone();
    let login = if password.is_empty() && cluster::is_on() {
        vec![own]
    } else if user.is_empty() {
        vec![password]
    } else {
        vec![user, password]
    };
    let has_password = login.last().is_some_and(|password| !password.is_empty());
    login.into_iter().filter(|_| has_password).collect()
}

fn read_primary(host: &[u8], port: &[u8]) -> Outcome<Option<Address>> {
    (!cluster::is_on()).then_some(()).ok_or(NOT_IN_CLUSTER)?;
    (!failover::is_running())
        .then_some(())
        .ok_or(FAILING_OVER)?;
    if host.eq_ignore_ascii_case(b"NO") && port.eq_ignore_ascii_case(b"ONE") {
        return Ok(None);
    }
    let port = parse_number(port, 0..=65535).ok_or(BAD_PORT)?;
    Ok(Some((String::from_utf8_lossy(host).into(), port as u16)))
}

pub fn change_primary(address: Option<Address>, hands_over: bool) -> Option<()> {
    replace_primary(address, hands_over, false)
}

fn replace_primary(address: Option<Address>, hands_over: bool, keeps_position: bool) -> Option<()> {
    let mut primary = PRIMARY.lock().ok()?;
    let whole = primary.as_ref().filter(|primary| primary.is_whole);
    let kept = whole.filter(|_| keeps_position || address.is_none());
    let (is_whole, position) = (kept.is_some(), kept.map_or(0, |primary| primary.position));
    if POSITION.fetch_max(position, Relaxed) < position {
        send_to_all(Vec::new(), None, None);
    }
    let round = address
        .as_ref()
        .map_or(0, |_| LAST_ROUND.fetch_add(1, Relaxed) + 1);
    ROUND.store(round, Relaxed);
    note_loading(false);
    if round == 0 {
        valkey_copy::forget();
    }
    *primary = address.map(|(host, port)| Primary {
        task: tokio::spawn(keep_following((host.clone(), port), round, hands_over)).abort_handle(),
        host,
        port,
        round,
        name: NAME.clone(),
        position,
        state: State::Connect,
        changed: None,
        is_whole,
        started: 0,
        progress: None,
    });
    if round > 0 {
        blocking::note_changed_role();
    }
    Some(())
}

pub fn follow_in_cluster(address: Option<Address>, is_same_shard: bool) -> Option<()> {
    let show = |primary: &Primary| (primary.host.clone(), primary.port);
    let followed = PRIMARY.lock().ok()?.as_ref().map(show);
    (followed == address)
        .then_some(())
        .or_else(|| replace_primary(address, false, is_same_shard))
}

pub fn find_followed() -> Option<Address> {
    let primary = hold(&PRIMARY);
    let primary = primary.as_ref().filter(|_| !cluster::is_on())?;
    Some((primary.host.clone(), primary.port))
}

pub fn find_redirect() -> Option<String> {
    let primary = hold(&PRIMARY);
    let Primary { host, port, .. } = primary.as_ref()?;
    Some(format!("-REDIRECT {host}:{port}\r\n"))
}

pub fn find_silence() -> Option<Duration> {
    let changed = hold(&PRIMARY).as_ref()?.changed;
    changed.map(|changed| changed.elapsed())
}

pub fn find_offset() -> u64 {
    let primary = PRIMARY.lock();
    let offset = primary.map_or(None, |primary| {
        let primary = primary.as_ref()?;
        Some((primary.position + 1) * u64::from(primary.is_whole))
    });
    offset.unwrap_or(POSITION.load(Relaxed) + 1)
}

pub fn follow_from_start(host: &str, port: &str) -> Outcome<()> {
    let primary = read_primary(host.as_bytes(), port.as_bytes())?;
    change_primary(primary, false).ok_or(BAD_PORT)
}

fn is_followed(address: &Option<Address>) -> bool {
    let primary = hold(&PRIMARY);
    let both = primary.as_ref().zip(address.as_ref());
    both.is_some_and(|(primary, (host, port))| {
        primary.host.eq_ignore_ascii_case(host) && primary.port == *port
    })
}

pub fn follow(host: &[u8], port: &[u8], replies: &mut Vec<u8>) {
    let changed = read_primary(host, port).map(|address| {
        let is_same = is_followed(&address);
        if !is_same {
            change_primary(address, false);
        }
        ["+OK\r\n", SAME_PRIMARY][usize::from(is_same)]
    });
    replies.extend(changed.unwrap_or_else(|error| error).as_bytes());
}

fn update_primary(round: u64, update: impl FnOnce(&mut Primary)) -> Option<()> {
    let mut primary = PRIMARY.lock().ok()?;
    primary
        .as_mut()
        .filter(|primary| primary.round == round)
        .map(update)
}

fn leaves_primary(request: &[Key]) -> bool {
    let words: Vec<_> = request
        .iter()
        .map(|word| word.to_ascii_uppercase())
        .collect();
    let words: Vec<_> = words.iter().map(|word| &**word).collect();
    matches!(
        &*words,
        [b"CLUSTER", b"FAILOVER", b"FORCE" | b"TAKEOVER"]
            | [b"REPLICAOF" | b"SLAVEOF", b"NO", b"ONE"]
            | [b"CLUSTER", b"REPLICATE", b"NO", b"ONE"]
    )
}

pub async fn catch_up(request: &[Key]) {
    if !is_following() || !leaves_primary(request) {
        return;
    }
    let caught_up = CAUGHT_UP.notified();
    IS_ASKED.store(true, Relaxed);
    ASKED.notify_waiters();
    let is_linked = hold(&PRIMARY).as_ref().is_some_and(Primary::is_linked);
    if is_linked {
        let _ = timeout(CATCH_UP_LIMIT, caught_up).await;
    }
}

fn is_empty(socket: &std::net::TcpStream) -> bool {
    !socket.peek(&mut [0]).is_ok_and(|length| length > 0)
}

async fn stays_empty(socket: &std::net::TcpStream, is_behind: bool) -> bool {
    if is_behind && is_empty(socket) {
        sleep(QUIET_PAUSE).await;
    }
    is_empty(socket)
}

pub async fn tell_when_empty<T>(
    socket: &std::net::TcpStream,
    arrived: &mut Arrived,
    round: u64,
    client: &mut Client,
) -> io::Result<T> {
    loop {
        let asked = ASKED.notified();
        if IS_ASKED.load(Relaxed) && is_empty(socket) {
            sleep(QUIET_PAUSE).await;
            IS_ASKED.store(false, Relaxed);
            let applied = arrived.apply_whole(round, client);
            applied.ok_or(io::Error::other(NOT_APPLIED))?;
            CAUGHT_UP.notify_waiters();
        }
        asked.await;
    }
}

async fn keep_following(address: Address, round: u64, mut hands_over: bool) {
    loop {
        let ended = follow_once(&address, round, &mut hands_over).await;
        let has_failed = ended.is_err_and(|error| error.to_string() == NOT_APPLIED);
        update_primary(round, Primary::end_link);
        CAUGHT_UP.notify_waiters();
        sleep([RETRY_PAUSE, COPY_AGAIN_PAUSE][usize::from(has_failed)]).await;
    }
}

pub async fn ask_line(
    words: &[&[u8]],
    input: &mut (impl AsyncBufRead + Unpin),
    output: &mut WriteHalf<'_>,
) -> Result<Vec<u8>> {
    let mut request = Vec::new();
    write_request(words, &mut request);
    send(output, &mut request).await?;
    Ok(timeout(link_limit(), read_line(input, "")).await??)
}

async fn ask(
    words: &[&[u8]],
    start: &[u8],
    input: &mut (impl AsyncBufRead + Unpin),
    output: &mut WriteHalf<'_>,
) -> Result<Vec<u8>> {
    let line = ask_line(words, input, output).await?;
    let rest = line.strip_prefix(start).ok_or("refused")?;
    Ok(rest.to_vec())
}

async fn check_target(
    input: &mut (impl AsyncBufRead + Unpin),
    output: &mut WriteHalf<'_>,
) -> Result<()> {
    let length = ask(&[b"INFO", b"replication"], b"$", input, output).await?;
    let length = parse_number(&length, 0..=PIECE as i64).ok_or("no length")?;
    let mut text = vec![0; length as usize + 2];
    timeout(link_limit(), input.read_exact(&mut text)).await??;
    let text = String::from_utf8_lossy(&text);
    let name = format!("master_replid:{}", *NAME);
    let has_data = ["master_link_status:up", &name].map(|line| text.contains(line));
    if has_data != [true; 2] {
        failover::end_without_change();
        return Err("refused".into());
    }
    Ok(())
}

async fn follow_once((host, port): &Address, round: u64, hands_over: &mut bool) -> Result<()> {
    update_primary(round, |primary| primary.state = State::Connecting);
    let mut stream = timeout(link_limit(), source::connect((&**host, *port))).await??;
    update_primary(round, |primary| primary.state = State::Handshake);
    stream.set_nodelay(true)?;
    let address = stream.peer_addr()?;
    let login = list_login();
    let mut client = Client::new(&stream, address, true).ok_or("refused")?;
    client.trust();
    client.listed.set(FROM_PRIMARY, true);
    let socket = std::net::TcpStream::from(stream.as_fd().try_clone_to_owned()?);
    let (input, mut output) = stream.split();
    let mut input = BufReader::with_capacity(PIECE, Input::new(input));
    if !login.is_empty() {
        let login = login.iter().map(|word| &**word);
        let words: Vec<_> = [&b"AUTH"[..]].into_iter().chain(login).collect();
        ask(&words, b"+", &mut input, &mut output).await?;
    }
    if *hands_over {
        check_target(&mut input, &mut output).await?;
        let words: [&[u8]; 3] = [b"REPLICAOF", b"NO", b"ONE"];
        ask(&words, b"+", &mut input, &mut output).await?;
        *hands_over = false;
        failover::note_taken();
    }
    let (port, host) = (announced_port().into_bytes(), announced_host());
    let host = Some(&*host).filter(|host| !host.is_empty());
    let mut words = vec![&b"HOTKEEP.FOLLOW"[..], &port];
    words.extend(host);
    let line = ask_line(&words, &mut input, &mut output).await?;
    let mut link = Link {
        input,
        output,
        socket,
        client,
        round,
    };
    if line.starts_with(NO_COMMAND) {
        return valkey_copy::follow(link, &port, host).await;
    }
    line.starts_with(b"+").then_some(()).ok_or("refused")?;
    link.count_input();
    follow_hotkeep(link).await
}

pub fn note_start(round: u64) {
    valkey_copy::forget();
    update_primary(round, |primary| {
        primary.state = State::Sync;
        primary.started = 0;
        primary.progress = Some(Progress::new());
    });
}

pub fn note_copied(round: u64, added: u64, total: u64) {
    update_primary(round, |primary| {
        if let Some(progress) = &mut primary.progress {
            progress.heard = Instant::now();
            progress.total = total;
            progress.read += added;
        }
    });
}

pub fn note_long_copy(round: u64) {
    let is_empty = (0..database_count()).all(|database| room::keys(database) == 0);
    update_primary(round, |primary| {
        primary.started = now() / 1000;
        note_loading(is_empty && !primary.is_whole);
    });
}

pub fn note_whole(round: u64, position: u64, name: &[u8]) {
    update_primary(round, |primary| {
        primary.state = State::Connected;
        if let Some(progress) = primary.progress.take() {
            COPY_TIME.store(progress.start.elapsed().as_millis() as i64, Relaxed);
        }
        note_loading(false);
        primary.changed = Some(Instant::now());
        primary.is_whole = true;
        primary.position = position;
        primary.name = String::from_utf8_lossy(name).into();
    });
}

async fn follow_hotkeep(link: Link<'_>) -> Result<()> {
    let Link {
        mut input,
        mut output,
        socket,
        mut client,
        round,
    } = link;
    note_start(round);
    let mut copy = Some(Copy::start(&mut client).await);
    let mut arrived = Arrived::new(client.database);
    let mut last_confirmed = 0;
    loop {
        let mut request = Vec::new();
        if let Some(length) = read_buffered(input.buffer(), &mut request) {
            input.consume(length);
        } else {
            let next = read_request((&mut input).take(REQUEST_LIMIT), true);
            let telling = tell_when_empty(&socket, &mut arrived, round, &mut client);
            let next = timeout(link_limit(), first_of(next, telling)).await;
            if !matches!(next, Ok(Ok(_))) {
                arrived.apply_whole(round, &mut client);
            }
            request = next??;
            make_room().await;
            yield_now().await;
        }
        match &*request {
            [name, position, primary_name] if **name == *b"POSITION" => {
                let position = parse_number(position, 0..=i64::MAX).ok_or("no position")? as u64;
                arrived.apply(round, &mut client).ok_or(NOT_APPLIED)?;
                if let Some(copy) = copy.take() {
                    copy.finish(round, &mut client).ok_or(NOT_APPLIED)?;
                    arrived = Arrived::new(client.database);
                }
                note_whole(round, position, primary_name);
                let unconfirmed = position - last_confirmed;
                let has_read_all = input.buffer().is_empty()
                    && stays_empty(&socket, unconfirmed > PIECE as u64).await;
                if has_read_all || unconfirmed >= CONFIRM_LIMIT {
                    last_confirmed = position;
                    let mut confirmed = format!("{position}\r\n").into_bytes();
                    let _ = send(&mut output, &mut confirmed).await;
                }
            }
            _ if let Some(copy) = &mut copy => {
                let length = measure(&request);
                note_copied(round, length, 0);
                copy.add(request, round, &mut client).ok_or(NOT_APPLIED)?;
                copy.wait(length as usize, round).await;
            }
            _ => {
                arrived
                    .take(request, round, &mut client)
                    .ok_or(NOT_APPLIED)?;
            }
        }
    }
}

impl Arrived {
    pub fn new(database: usize) -> Arrived {
        Arrived {
            changes: Transaction::new(database),
            shards: Vec::new(),
            memory: 0,
            in_multi: false,
        }
    }

    pub fn database(&self) -> usize {
        self.changes.database
    }

    pub fn is_full(&self) -> bool {
        !self.in_multi && self.memory >= APPLIED_TOGETHER
    }

    pub fn take(&mut self, request: Vec<Key>, round: u64, client: &mut Client) -> Option<()> {
        self.add(request)?;
        if self.is_full() {
            self.apply(round, client)?;
        }
        Some(())
    }

    pub fn add(&mut self, request: Vec<Key>) -> Option<()> {
        match &*request {
            [name] if **name == *b"MULTI" => self.in_multi = true,
            [name] if **name == *b"EXEC" => self.in_multi = false,
            _ => self.queue(request)?,
        }
        if !self.in_multi {
            self.memory += REQUEST_LIMIT - self.changes.memory_left;
            self.changes.memory_left = REQUEST_LIMIT;
        }
        Some(())
    }

    fn queue(&mut self, mut request: Vec<Key>) -> Option<()> {
        let name = request.first()?.clone();
        let step = match (&*name, request.len()) {
            (b"SET" | b"PEXPIREAT", 3..) | (b"DEL", 2) | (PART_OF_GROUP, 4..) => request.len(),
            (b"MSET", 3..) => 2,
            _ => {
                let shards = commands::find_shards(&name, &request)?;
                return self.changes.add(&name, &mut request, shards);
            }
        };
        let first = self.changes.database * SHARDS;
        let keys = request[1..].iter().step_by(step);
        self.shards
            .extend(keys.map(|key| first + find_shard(hash_key(key))));
        self.changes.queue(&name, request)
    }

    pub fn apply_whole(&mut self, round: u64, client: &mut Client) -> Option<()> {
        let waits = self.in_multi.then_some(());
        waits.or_else(|| self.apply(round, client))
    }

    pub fn apply(&mut self, round: u64, client: &mut Client) -> Option<()> {
        if self.changes.requests.is_empty() {
            return Some(());
        }
        let next = Arrived::new(self.changes.database);
        let Arrived {
            changes,
            mut shards,
            ..
        } = mem::replace(self, next);
        shards.extend(changes.list_shards());
        shards.sort_unstable();
        shards.dedup();
        let mut held = Locks::new(client.database);
        held.in_multi = true;
        held.tables.reserve(shards.len());
        keys::lock_sorted(shards.into_iter(), &mut held)?;
        is_current(round).then_some(())?;
        IS_APPLYING.set(true);
        let applied = changes.go_on(held, client, &mut Vec::new());
        IS_APPLYING.set(false);
        blocking::serve_ready();
        applied
    }
}

fn find_listed() -> Option<backlog::State> {
    let replicas = REPLICAS.lock().ok()?;
    backlog::state().filter(|_| replicas.is_empty())
}

fn find_lag(heard: i64) -> i64 {
    (now() - heard).max(0) / 1000 * i64::from(heard > 0)
}

pub fn describe() -> Option<String> {
    let mut lines = vec!["# Replication".to_string()];
    let mut name = NAME.clone();
    let mut offset = position();
    match &*PRIMARY.lock().ok()? {
        Some(primary) => {
            name.clone_from(&primary.name);
            offset = primary.position;
            lines.extend(primary.describe());
        }
        None => {
            lines.push("role:master".into());
            if let Some(listed) = find_listed() {
                (name, offset) = (listed.id, listed.last);
            }
        }
    }
    let good = needs_good().then(|| format!("min_slaves_good_slaves:{}", count_good()));
    let replicas = REPLICAS.lock().ok()?;
    lines.push(format!(
        "connected_slaves:{}",
        replicas.len() + valkey_feed::count_followers()
    ));
    lines.extend(good);
    for (number, replica) in replicas.values().enumerate() {
        let (host, port) = (&replica.host, &replica.port);
        let state = ["send_bulk", "online"][usize::from(replica.is_copied.load(Relaxed))];
        let confirmed = replica.confirmed.load(Relaxed);
        let lag = find_lag(replica.heard.load(Relaxed));
        lines.push(format!(
            "slave{number}:ip={host},port={port},state={state},offset={confirmed},lag={lag},\
            type=replica"
        ));
    }
    let mut number = replicas.len();
    valkey_feed::visit_followers(|follower| {
        let (host, port, offset) = (&follower.host, &follower.port, follower.offset);
        let lag = find_lag(follower.heard);
        let state = ["send_bulk", "online"][usize::from(follower.is_copied)];
        lines.push(format!(
            "slave{number}:ip={host},port={port},state={state},offset={offset},lag={lag},\
            type=replica"
        ));
        number += 1;
    });
    lines.push("replicas_waiting_psync:0".into());
    lines.push(format!("master_replid:{name}"));
    lines.push(format!("master_replid2:{}", "0".repeat(name.len())));
    lines.push(format!("master_repl_offset:{offset}"));
    lines.push("second_repl_offset:-1".into());
    lines.extend(backlog::describe());
    lines.push(format!("master_failover_state:{}", failover::state()));
    lines.push(format!("hotkeep_failed_commands:{}", FAILED.load(Relaxed)));
    Some(lines.join("\r\n") + "\r\n")
}

pub fn describe_role(replies: &mut Vec<u8>) -> Option<()> {
    if let Some(primary) = &*PRIMARY.lock().ok()? {
        let states = ["connect", "connecting", "handshake", "sync", "connected"];
        let state = states[primary.state as usize];
        let offset = primary.is_linked().then_some(primary.position as i64);
        replies.extend(b"*5\r\n$5\r\nslave\r\n");
        bulk(primary.host.as_bytes(), replies)?;
        write!(replies, ":{}\r\n", primary.port).ok()?;
        bulk(state.as_bytes(), replies)?;
        return write!(replies, ":{}\r\n", offset.unwrap_or(-1)).ok();
    }
    let position = find_listed().map_or(POSITION.load(Relaxed), |listed| listed.last);
    let replicas = REPLICAS.lock().ok()?;
    write!(
        replies,
        "*3\r\n$6\r\nmaster\r\n:{position}\r\n*{}\r\n",
        replicas.len() + valkey_feed::count_followers()
    )
    .ok()?;
    for replica in replicas.values() {
        let confirmed = replica.confirmed.load(Relaxed).to_string();
        bulks(
            '*',
            3,
            [&replica.host, &replica.port, &confirmed].iter(),
            replies,
        )?;
    }
    valkey_feed::visit_followers(|follower| {
        let offset = follower.offset.to_string();
        bulks(
            '*',
            3,
            [&follower.host, &follower.port, &offset].iter(),
            replies,
        );
    });
    Some(())
}
