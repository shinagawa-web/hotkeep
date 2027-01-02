use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};
use std::{io, mem};

use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::runtime::Builder;
use tokio::task::{JoinHandle, block_in_place};
use tokio::time::{sleep, timeout};

use crate::counts;
use crate::hyperloglog;
use crate::valkey_format::{BAD_DATA, SKIPS_SUMS};
use crate::valkey_writer::write_dump;
use crate::watch::Watching;
use crate::{
    CLOCK, Key, Locks, NEVER, NOT_A_NUMBER, Outcome, PIECE, REMOVE_PAUSE, SYNTAX_ERROR, Table,
    Value, View, bulk, bulks, cluster, commands, events, find_shard, hash_key, keys, lock_shard,
    missing, now, parse_number, read_line, scripts, uses, valkey_format, values,
};

const BUSY: &str = "-BUSYKEY Target key name already exists.\r\n";
const NEGATIVE_TIME: &str = "-ERR Invalid TTL value, must be >= 0\r\n";
const TOO_LATE: &str = "-ERR invalid expire time in 'restore' command\r\n";
const BAD_IDLE_TIME: &str = "-ERR Invalid IDLETIME value, must be >= 0\r\n";
const BAD_FREQUENCY: &str = "-ERR Invalid FREQ value, must be >= 0 and <= 255\r\n";
const TWO_KEY_PLACES: &str = "-ERR When using MIGRATE KEYS option, \
    the key argument must be set to the empty string\r\n";
const NOT_WRITTEN: &str = "-IOERR error or timeout writing to target instance\r\n";
const NOT_ANSWERED: &str = "-IOERR error or timeout reading to target instance\r\n";
const STILL_CHANGING: &str = "-ERR the key changed each time it was sent\r\n";
const TARGET_ERROR: &[u8] = b"-ERR Target instance replied with error: ";
const DEFAULT_TIMEOUT: i64 = 1000;
const TRIES: usize = 5;

static HOLDING: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
struct RestoreOptions {
    replaces: bool,
    is_end: bool,
    idle: Option<i64>,
    frequency: Option<i64>,
}

impl RestoreOptions {
    fn used(&self) -> Option<u32> {
        find_used(self.idle, self.frequency)
    }
}

pub struct MigrateOptions<'a> {
    pub keys: &'a [Key],
    address: String,
    database: i64,
    limit: Duration,
    copies: bool,
    replaces: bool,
    login: &'a [Key],
}

pub struct Migration {
    from: usize,
    keys: VecDeque<(Key, usize)>,
    address: String,
    limit: Duration,
    copies: bool,
    replaces: bool,
    greeting: Vec<Vec<Key>>,
    is_holding: bool,
    is_for_valkey: bool,
}

struct Sent {
    key: Key,
    tries: usize,
    watching: Watching,
    is_removed: bool,
}

struct Batch {
    from: usize,
    sent: Vec<Sent>,
}

pub struct Target {
    stream: BufReader<TcpStream>,
    limit: Duration,
    end: Option<Instant>,
}

pub fn is_holding(name: &[u8]) -> bool {
    HOLDING.load(Relaxed) > 0 && !name.starts_with(b"RESTORE")
}

pub fn dump(key: &[u8], protocol: i64, held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let hash = hash_key(key);
    let shard = lock_shard(hash, held)?;
    match counts::found(shard.get(hash, key)) {
        Some(item) => bulk(&to_dump(item.value()), replies)?,
        None => missing(protocol, replies),
    }
    Some(())
}

fn to_dump(value: View) -> Vec<u8> {
    match value {
        View::Text(text) if hyperloglog::for_valkey(text).is_some() => values::to_bytes(value),
        _ => to_valkey(value),
    }
}

fn to_valkey(value: View) -> Vec<u8> {
    let mut bytes = Vec::new();
    let written = write_dump(value, &mut bytes);
    written.map_or_else(|_| values::to_bytes(value), |()| bytes)
}

pub fn find_used(idle: Option<i64>, frequency: Option<i64>) -> Option<u32> {
    if uses::are_counted() {
        return frequency.map(|count| uses::with_count(count as u32));
    }
    let pauses = idle? % uses::IDLE_TIMES * 1000 / REMOVE_PAUSE.as_millis() as i64;
    Some(CLOCK.load(Relaxed).saturating_sub(pauses as u32))
}

fn read_restore(options: &[Key]) -> Outcome<RestoreOptions> {
    let mut read = RestoreOptions::default();
    let mut rest = options.iter();
    while let Some(option) = rest.next() {
        let mut number = || {
            let number = rest.next().ok_or(SYNTAX_ERROR)?;
            parse_number(number, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)
        };
        match &*option.to_ascii_uppercase() {
            b"REPLACE" => read.replaces = true,
            b"ABSTTL" => read.is_end = true,
            b"IDLETIME" if read.frequency.is_none() => {
                let idle = Some(number()?).filter(|idle| *idle >= 0);
                read.idle = Some(idle.ok_or(BAD_IDLE_TIME)?);
            }
            b"FREQ" if read.idle.is_none() => {
                let frequency = Some(number()?).filter(|number| (0..=255).contains(number));
                read.frequency = Some(frequency.ok_or(BAD_FREQUENCY)?);
            }
            _ => return Err(SYNTAX_ERROR),
        }
    }
    Ok(read)
}

pub fn read_value(time: &[u8], bytes: &[u8], is_end: bool) -> Outcome<(Value, i64)> {
    let time = parse_number(time, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
    let start = if is_end { 0 } else { now() };
    let expiry = match time {
        0 => NEVER,
        ..0 => return Err(NEGATIVE_TIME),
        _ => time.checked_add(start).ok_or(TOO_LATE)?,
    };
    Ok((read_dumped(bytes)?, expiry))
}

fn read_dumped(bytes: &[u8]) -> Outcome<Value> {
    let value = values::from_bytes(bytes);
    let value = value.map_or_else(|| valkey_format::from_bytes(bytes), Ok);
    if SKIPS_SUMS.load(Relaxed) && bytes.starts_with(&[values::VERSION]) {
        return value.or_else(|_| values::from_unchecked(bytes).ok_or(BAD_DATA));
    }
    value
}

pub fn restore(
    key: &Key,
    [time, bytes]: [&Key; 2],
    options: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let options = match read_restore(options) {
        Ok(options) => options,
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    let read = read_value(time, bytes, options.is_end);
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let is_taken = !options.replaces && shard.get(hash, key).is_some();
    let is_leaving = cluster::is_on() && shard.leaving.contains(key);
    let read = match (is_taken, is_leaving) {
        (true, _) => Err(BUSY),
        (_, true) => Err(cluster::TRY_AGAIN),
        _ => read,
    };
    match read {
        Ok((value, expiry)) => {
            let replaced = shard.remove(hash, key);
            shard.insert_unless_past(hash, key.clone(), value, expiry);
            if let Some(used) = options.used()
                && let Some(item) = shard.get(hash, key)
            {
                item.used.store(used, Relaxed);
            }
            drop(shard);
            drop(replaced);
            held.forget_idle(key);
            replies.extend(b"+OK\r\n");
        }
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

fn find_listed(request: &[Key]) -> Option<&[Key]> {
    let mut rest = &request[6..];
    loop {
        let (word, after) = rest.split_first()?;
        let skipped = match &*word.to_ascii_uppercase() {
            b"KEYS" => return Some(after),
            b"AUTH" => 1,
            b"AUTH2" => 2,
            _ => 0,
        };
        rest = after.get(skipped..)?;
    }
}

pub fn find_keys(request: &[Key]) -> &[Key] {
    match find_listed(request) {
        Some(keys) if request[3].is_empty() => keys,
        Some(_) => &[],
        None => &request[3..4],
    }
}

pub fn show_keys(request: &[Key]) -> Option<&[Key]> {
    let mut words = request[2..request.len() - 1].iter();
    if words.any(|word| word.eq_ignore_ascii_case(b"KEYS")) {
        return Some(find_keys(request)).filter(|keys| !keys.is_empty());
    }
    Some(&request[3..4])
}

pub fn read(request: &[Key]) -> Outcome<MigrateOptions<'_>> {
    let (mut keys, mut login) = (&request[3..4], &[][..]);
    let (mut copies, mut replaces) = (false, false);
    let mut rest = &request[6..];
    while let [option, after @ ..] = rest {
        rest = after;
        let count = match &*option.to_ascii_uppercase() {
            b"COPY" => {
                copies = true;
                continue;
            }
            b"REPLACE" => {
                replaces = true;
                continue;
            }
            b"KEYS" if !request[3].is_empty() => return Err(TWO_KEY_PLACES),
            b"KEYS" => {
                keys = rest;
                break;
            }
            b"AUTH" => 1,
            b"AUTH2" => 2,
            _ => return Err(SYNTAX_ERROR),
        };
        (login, rest) = rest.split_at_checked(count).ok_or(SYNTAX_ERROR)?;
    }
    let [database, limit] = [&request[4], &request[5]].map(|number| {
        let number = parse_number(number, i64::MIN..=i64::MAX);
        number.ok_or(NOT_A_NUMBER)
    });
    let (database, limit) = (database?, limit?);
    let limit = Some(limit).filter(|limit| *limit > 0);
    let [host, port] = [&request[1], &request[2]].map(|word| String::from_utf8_lossy(word));
    Ok(MigrateOptions {
        keys,
        address: format!("{host}:{port}"),
        database,
        limit: Duration::from_millis(limit.unwrap_or(DEFAULT_TIMEOUT) as u64),
        copies,
        replaces,
        login,
    })
}

impl MigrateOptions<'_> {
    pub fn start(self, from: usize) -> Migration {
        let mut greeting = Vec::new();
        if !self.login.is_empty() {
            greeting.push([&[b"AUTH"[..].into()], self.login].concat());
        }
        let database = self.database.to_string().into_bytes();
        greeting.push(vec![b"SELECT"[..].into(), database.into()]);
        Migration {
            from,
            keys: self.keys.iter().map(|key| (key.clone(), 0)).collect(),
            address: self.address,
            limit: self.limit,
            copies: self.copies,
            replaces: self.replaces,
            greeting,
            is_holding: false,
            is_for_valkey: false,
        }
    }
}

impl Migration {
    pub async fn run(mut self, replies: &mut Vec<u8>) {
        let from = self.from;
        self.keys.retain(|(key, _)| is_present(from, key));
        if self.keys.is_empty() {
            replies.extend(b"+NOKEY\r\n");
            return;
        }
        let error = self.send().await.err();
        replies.extend(error.unwrap_or(b"+OK\r\n".into()));
    }

    async fn send(mut self) -> Result<(), Vec<u8>> {
        let mut target = self.greet(None).await?;
        let mut refused = Ok(());
        while !self.keys.is_empty() {
            let (requests, mut batch) = self.next_requests().await?;
            let answered = self.finish(&mut target, &requests, &mut batch).await;
            let _ = batch.release().await;
            refused = refused.and(answered?);
        }
        refused
    }

    async fn greet(&self, end: Option<Instant>) -> Result<Target, Vec<u8>> {
        let limit = self.limit;
        let stream = within(limit, TcpStream::connect(&self.address), NOT_WRITTEN).await?;
        let stream = BufReader::new(stream);
        let mut target = Target { stream, limit, end };
        for words in &self.greeting {
            let mut request = Vec::new();
            bulks('*', words.len(), words.iter(), &mut request);
            target.write(&request).await?;
            target.read_reply().await??;
        }
        Ok(target)
    }

    pub fn run_in_script(mut self, held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
        let keys = mem::take(&mut self.keys);
        for (key, tries) in keys {
            let hash = hash_key(&key);
            if lock_shard(hash, held)?.get(hash, &key).is_some() {
                self.keys.push_back((key, tries));
            }
        }
        if self.keys.is_empty() {
            replies.extend(b"+NOKEY\r\n");
            return Some(());
        }
        let error = block_in_place(|| {
            let runtime = Builder::new_current_thread().enable_all().build().ok()?;
            let sent = runtime.block_on(self.send_held(held));
            runtime.shutdown_background();
            Some(sent.err())
        })?;
        replies.extend(error.unwrap_or(b"+OK\r\n".into()));
        Some(())
    }

    async fn send_held(&mut self, held: &mut Locks) -> Result<(), Vec<u8>> {
        let mut target = self.greet(Instant::now().checked_add(self.limit)).await?;
        let mut refused = Ok(());
        while !self.keys.is_empty() {
            let (requests, sent) = self.read_held(held);
            let is_own_form = !self.is_for_valkey;
            target.write(&requests).await?;
            for key in sent {
                let reply = target.read_restored().await?;
                if is_own_form && reply.as_ref().is_err_and(|error| is_unread(error)) {
                    self.is_for_valkey = true;
                    self.keys.push_back((key, 0));
                } else if reply.is_err() {
                    refused = refused.and(reply);
                } else if !self.copies {
                    remove_held(&key, held);
                }
            }
        }
        refused
    }

    fn read_held(&mut self, held: &mut Locks) -> (Vec<u8>, Vec<Key>) {
        let (to_bytes, mut requests, mut sent) = (self.form(), Vec::new(), Vec::new());
        while requests.len() < PIECE
            && let Some((key, _)) = self.keys.pop_front()
        {
            let hash = hash_key(&key);
            let shard = lock_shard(hash, held);
            let found = shard.as_ref().and_then(|shard| shard.get(hash, &key));
            if let Some(item) = found {
                let bytes = to_bytes(item.value());
                self.add_restore(&key, item.expiry(), &bytes, self.replaces, &mut requests);
                sent.push(key);
            }
        }
        (requests, sent)
    }

    fn form(&self) -> fn(View) -> Vec<u8> {
        match self.is_for_valkey {
            true => to_valkey,
            false => values::to_bytes,
        }
    }

    fn add_restore(
        &self,
        key: &[u8],
        expiry: i64,
        bytes: &[u8],
        replaces: bool,
        requests: &mut Vec<u8>,
    ) {
        let expiry = expiry.max(0).to_string();
        let words = [b"RESTORE", key, expiry.as_bytes(), bytes, b"ABSTTL"];
        let words = words.into_iter().chain(replaces.then_some(&b"REPLACE"[..]));
        if cluster::is_on() {
            bulks('*', 1, [b"ASKING"].iter(), requests);
        }
        bulks('*', words.clone().count(), words, requests);
    }

    async fn finish(
        &mut self,
        target: &mut Target,
        requests: &[u8],
        batch: &mut Batch,
    ) -> Outcome<Result<(), Vec<u8>>> {
        let (mut refused, is_own_form) = (Ok(()), !self.is_for_valkey);
        target.write(requests).await?;
        for sent in &mut batch.sent {
            let reply = target.read_restored().await?;
            if is_own_form && reply.as_ref().is_err_and(|error| is_unread(error)) {
                self.is_for_valkey = true;
                self.keys.push_back((sent.key.clone(), sent.tries));
            } else if reply.is_err() {
                refused = refused.and(reply);
            } else if !self.copies {
                sent.is_removed = until_free(|| remove(self.from, sent)).await;
                let again = (!sent.is_removed).then(|| (sent.key.clone(), sent.tries + 1));
                self.keys.extend(again);
            }
        }
        Ok(refused)
    }

    async fn next_requests(&mut self) -> Outcome<(Vec<u8>, Batch)> {
        let (from, sent) = (self.from, Vec::new());
        let to_bytes = self.form();
        let (mut requests, mut batch) = (Vec::new(), Batch { from, sent });
        while requests.len() < PIECE
            && let Some((key, tries)) = self.keys.pop_front()
        {
            (tries < TRIES).then_some(()).ok_or(STILL_CHANGING)?;
            HOLDING.fetch_add(usize::from(tries > 0 && !self.is_holding), Relaxed);
            self.is_holding |= tries > 0;
            let mut watching = Watching::default();
            let gone = (to_bytes(View::Text(b"")), 1);
            let found = until_free(|| read_key(from, &key, to_bytes, &mut watching)).await;
            if found.is_none() && cluster::is_on() {
                continue;
            }
            let (bytes, expiry) = found.unwrap_or(gone);
            let replaces = self.replaces || tries > 0;
            self.add_restore(&key, expiry, &bytes, replaces, &mut requests);
            batch.sent.push(Sent {
                key,
                tries,
                watching,
                is_removed: false,
            });
        }
        Ok((requests, batch))
    }
}

impl Drop for Migration {
    fn drop(&mut self) {
        HOLDING.fetch_sub(usize::from(self.is_holding), Relaxed);
    }
}

impl Batch {
    fn release(&mut self) -> JoinHandle<()> {
        let (from, sent) = (self.from, mem::take(&mut self.sent));
        tokio::spawn(async move {
            for sent in sent.iter().filter(|sent| !sent.is_removed) {
                until_free(|| stay(from, &sent.key)).await;
            }
        })
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        self.release();
    }
}

impl Table {
    fn holds(&self, name: &[u8], request: &[Key]) -> bool {
        if self.leaving.is_empty() || name.starts_with(b"RESTORE") {
            return false;
        }
        let mut keys = commands::find_valid_keys(name, request)
            .into_iter()
            .flatten();
        let is_free = commands::is_script(name) && !scripts::keeps_to_keys(name, request);
        let changes_data = commands::is_write(name) || scripts::may_change(name, request);
        let is_touched = is_free | keys.any(|key| self.leaving.contains(key));
        changes_data & (is_touched | self.has_mover_to(&self.leaving))
    }
}

pub fn holds(name: &[u8], request: &[Key], held: &Locks) -> bool {
    cluster::is_on() && held.tables.values().any(|table| table.holds(name, request))
}

impl Target {
    pub async fn open(address: &str, limit: Duration) -> Result<Target, String> {
        let stream = timeout(limit, TcpStream::connect(address)).await;
        let stream = stream.map_err(io::Error::from).flatten();
        let stream = stream.map_err(|error| {
            let error = error.to_string();
            let reason = error.split(" (os error").next().unwrap_or_default();
            format!("Unable to connect to target node: {reason}")
        })?;
        let stream = BufReader::new(stream);
        let mut target = Target {
            stream,
            limit,
            end: None,
        };
        let login = cluster::build_login();
        target.ask(&login, usize::from(!login.is_empty())).await?;
        Ok(target)
    }

    pub async fn ask(&mut self, requests: &[u8], count: usize) -> Result<(), String> {
        self.write(requests).await?;
        for _ in 0..count {
            let answer = self.read_reply().await?;
            answer.map_err(|error| String::from_utf8_lossy(&error).into_owned())?;
        }
        Ok(())
    }

    pub async fn ask_once(&mut self, request: &[u8]) -> Option<Result<(), Vec<u8>>> {
        self.write(request).await.ok()?;
        self.read_reply().await.ok()
    }

    fn time_left(&self) -> Duration {
        let end = self.end.map(|end| end.duration_since(Instant::now()));
        end.unwrap_or(self.limit)
    }

    async fn read_restored(&mut self) -> Outcome<Result<(), Vec<u8>>> {
        if cluster::is_on() {
            let _ = self.read_reply().await?;
        }
        self.read_reply().await
    }

    async fn write(&mut self, bytes: &[u8]) -> Outcome<()> {
        for piece in bytes.chunks(PIECE) {
            within(self.time_left(), self.stream.write_all(piece), NOT_WRITTEN).await?;
        }
        Ok(())
    }

    async fn read_reply(&mut self) -> Outcome<Result<(), Vec<u8>>> {
        let limit = self.time_left();
        let line = within(limit, read_line(&mut self.stream, ""), NOT_ANSWERED).await?;
        let error = line.strip_prefix(b"-");
        let error = error.map(|error| [TARGET_ERROR, error, b"\r\n"].concat());
        Ok(error.map_or(Ok(()), Err))
    }
}

async fn within<T>(
    limit: Duration,
    work: impl Future<Output = io::Result<T>>,
    error: &'static str,
) -> Outcome<T> {
    let done = timeout(limit, work).await;
    done.ok().and_then(Result::ok).ok_or(error)
}

fn is_unread(error: &[u8]) -> bool {
    is_error(error, valkey_format::DAMAGED)
}

pub fn is_error(error: &[u8], expected: &str) -> bool {
    error.strip_prefix(TARGET_ERROR) == Some(&expected.as_bytes()[1..])
}

fn is_present(database: usize, key: &[u8]) -> bool {
    let hash = hash_key(key);
    let mut held = Locks::new(database);
    let shard = lock_shard(hash, &mut held);
    shard.is_some_and(|shard| shard.get(hash, key).is_some())
}

pub async fn until_free<T>(mut work: impl FnMut() -> Option<T>) -> T {
    loop {
        if let Some(done) = work() {
            return done;
        }
        scripts::REFUSED.set(false);
        sleep(cluster::HOLD_PAUSE).await;
    }
}

fn read_key(
    database: usize,
    key: &Key,
    to_bytes: fn(View) -> Vec<u8>,
    watching: &mut Watching,
) -> Option<Option<(Vec<u8>, i64)>> {
    watching.add(database, &mut [key.clone()])?;
    let hash = hash_key(key);
    let mut held = Locks::new(database);
    let mut shard = lock_shard(hash, &mut held)?;
    let found = shard.get(hash, key);
    let found = found.map(|item| (to_bytes(item.value()), item.expiry()));
    let is_first = found.is_some() && cluster::is_on() && shard.leaving.insert(key.clone());
    Some(found.filter(|_| is_first || !cluster::is_on()))
}

fn stay(database: usize, key: &[u8]) -> Option<bool> {
    let mut held = Locks::new(database);
    let mut shard = lock_shard(hash_key(key), &mut held)?;
    Some(shard.leaving.remove(key))
}

fn remove_held(key: &Key, held: &mut Locks) {
    let hash = hash_key(key);
    let removed = lock_shard(hash, held).and_then(|mut shard| shard.remove(hash, key));
    if removed.is_some() {
        events::tell(events::DELETED, held.database, key);
    }
}

fn remove(database: usize, sent: &mut Sent) -> Option<bool> {
    let hash = hash_key(&sent.key);
    let mut held = Locks::new(database);
    keys::lock([find_shard(hash)].into_iter(), &mut held)?;
    let is_same = !sent.watching.end(&mut held)? || cluster::is_on();
    let mut shard = lock_shard(hash, &mut held)?;
    let removed = is_same.then(|| {
        shard.leaving.remove(&sent.key);
        shard.remove(hash, &sent.key)
    });
    drop(shard);
    if matches!(removed, Some(Some(_))) {
        events::tell(events::DELETED, database, &sent.key);
    }
    drop(held);
    drop(removed);
    Some(is_same)
}
