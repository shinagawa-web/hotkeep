use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::counts;
use crate::watch::Watching;
use crate::{
    CLOCK, Key, Locks, NEVER, NOT_A_NUMBER, Outcome, PIECE, REMOVE_PAUSE, SYNTAX_ERROR, Value,
    bulk, bulks, cluster, find_shard, hash_key, keys, lock_shard, missing, now, parse_number,
    read_line, values,
};

const BUSY: &str = "-BUSYKEY Target key name already exists.\r\n";
const DAMAGED: &str = "-ERR DUMP payload version or checksum are wrong\r\n";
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
    has_frequency: bool,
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
    names: Vec<Key>,
    keys: VecDeque<(Key, usize)>,
    address: String,
    limit: Duration,
    copies: bool,
    replaces: bool,
    greeting: Vec<Vec<Key>>,
    is_holding: bool,
}

struct Sent {
    key: Key,
    tries: usize,
    watching: Watching,
}

struct Target {
    stream: BufReader<TcpStream>,
    limit: Duration,
}

pub fn is_holding(name: &[u8]) -> bool {
    HOLDING.load(Relaxed) > 0 && !name.starts_with(b"RESTORE")
}

pub fn dump(key: &[u8], protocol: i64, held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let hash = hash_key(key);
    let shard = lock_shard(hash, held)?;
    match counts::found(shard.get(hash, key)) {
        Some(item) => bulk(&values::to_bytes(&item.value), replies)?,
        None => missing(protocol, replies),
    }
    Some(())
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
            b"IDLETIME" if !read.has_frequency => {
                let idle = Some(number()?).filter(|idle| *idle >= 0);
                read.idle = Some(idle.ok_or(BAD_IDLE_TIME)?);
            }
            b"FREQ" if read.idle.is_none() => {
                let frequency = Some(number()?).filter(|number| (0..=255).contains(number));
                read.has_frequency = frequency.map(|_| true).ok_or(BAD_FREQUENCY)?;
            }
            _ => return Err(SYNTAX_ERROR),
        }
    }
    Ok(read)
}

fn read_value(time: &[u8], bytes: &[u8], is_end: bool) -> Outcome<(Value, i64)> {
    let time = parse_number(time, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
    let start = if is_end { 0 } else { now() };
    let expiry = match time {
        0 => NEVER,
        ..0 => return Err(NEGATIVE_TIME),
        _ => time.checked_add(start).ok_or(TOO_LATE)?,
    };
    Ok((values::from_bytes(bytes).ok_or(DAMAGED)?, expiry))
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
    match if is_taken { Err(BUSY) } else { read } {
        Ok((value, expiry)) => {
            let replaced = shard.remove(hash, key);
            shard.insert_unless_past(hash, key.clone(), value, expiry);
            if let Some(idle) = options.idle
                && let Some(item) = shard.get(hash, key)
            {
                let pauses = idle.saturating_mul(1000) / REMOVE_PAUSE.as_millis() as i64;
                let pauses = pauses.min(u32::MAX.into()) as u32;
                let used = CLOCK.load(Relaxed).saturating_sub(pauses);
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
            names: self.keys.to_vec(),
            keys: self.keys.iter().map(|key| (key.clone(), 0)).collect(),
            address: self.address,
            limit: self.limit,
            copies: self.copies,
            replaces: self.replaces,
            greeting,
            is_holding: false,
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
        let limit = self.limit;
        let stream = within(limit, TcpStream::connect(&self.address), NOT_WRITTEN).await?;
        let stream = BufReader::new(stream);
        let mut target = Target { stream, limit };
        for words in &self.greeting {
            let mut request = Vec::new();
            bulks('*', words.len(), words.iter(), &mut request);
            target.write(&request).await?;
            target.read_reply().await??;
        }
        let mut refused = Ok(());
        while !self.keys.is_empty() {
            let (requests, sent) = self.next_requests()?;
            target.write(&requests).await?;
            for mut sent in sent {
                if cluster::is_on() {
                    let _ = target.read_reply().await?;
                }
                let reply = target.read_reply().await?;
                if reply.is_err() {
                    refused = refused.and(reply);
                } else if !self.copies {
                    let is_done = remove(self.from, &sent.key, &mut sent.watching).unwrap_or(true);
                    self.keys
                        .extend((!is_done).then_some((sent.key, sent.tries + 1)));
                }
            }
        }
        refused
    }

    fn next_requests(&mut self) -> Outcome<(Vec<u8>, Vec<Sent>)> {
        let (mut requests, mut sent) = (Vec::new(), Vec::new());
        while requests.len() < PIECE
            && let Some((key, tries)) = self.keys.pop_front()
        {
            (tries < TRIES).then_some(()).ok_or(STILL_CHANGING)?;
            HOLDING.fetch_add(usize::from(tries > 0 && !self.is_holding), Relaxed);
            self.is_holding |= tries > 0;
            let mut watching = Watching::default();
            let gone = (values::to_bytes(&Value::Text(Key::default())), 1);
            let found = read_key(self.from, &key, &mut watching);
            let (bytes, expiry) = found.unwrap_or(gone);
            let expiry = expiry.max(0).to_string();
            let words = [b"RESTORE", &*key, expiry.as_bytes(), &bytes, b"ABSTTL"];
            let replace = (self.replaces || tries > 0).then_some(&b"REPLACE"[..]);
            let words = words.into_iter().chain(replace);
            if cluster::is_on() {
                bulks('*', 1, [b"ASKING"].iter(), &mut requests);
            }
            bulks('*', words.clone().count(), words, &mut requests);
            sent.push(Sent {
                key,
                tries,
                watching,
            });
        }
        Ok((requests, sent))
    }
}

impl Drop for Migration {
    fn drop(&mut self) {
        HOLDING.fetch_sub(usize::from(self.is_holding), Relaxed);
        for key in &self.names {
            let mut held = Locks::new(self.from);
            let table = lock_shard(hash_key(key), &mut held);
            table.map(|mut table| table.leaving.remove(key));
        }
    }
}

impl Target {
    async fn write(&mut self, bytes: &[u8]) -> Outcome<()> {
        for piece in bytes.chunks(PIECE) {
            within(self.limit, self.stream.write_all(piece), NOT_WRITTEN).await?;
        }
        Ok(())
    }

    async fn read_reply(&mut self) -> Outcome<Result<(), Vec<u8>>> {
        let line = within(self.limit, read_line(&mut self.stream, ""), NOT_ANSWERED).await?;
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

fn is_present(database: usize, key: &[u8]) -> bool {
    let hash = hash_key(key);
    let mut held = Locks::new(database);
    let shard = lock_shard(hash, &mut held);
    shard.is_some_and(|shard| shard.get(hash, key).is_some())
}

fn read_key(database: usize, key: &Key, watching: &mut Watching) -> Option<(Vec<u8>, i64)> {
    watching.add(database, &mut [key.clone()])?;
    let hash = hash_key(key);
    let mut held = Locks::new(database);
    let mut shard = lock_shard(hash, &mut held)?;
    shard.leaving.insert(key.clone());
    let item = shard.get(hash, key)?;
    Some((values::to_bytes(&item.value), item.expiry()))
}

fn remove(database: usize, key: &[u8], watching: &mut Watching) -> Option<bool> {
    let hash = hash_key(key);
    let mut held = Locks::new(database);
    keys::lock([find_shard(hash)].into_iter(), &mut held)?;
    let is_same = !watching.end(&mut held)?;
    let mut shard = lock_shard(hash, &mut held)?;
    let removed = is_same.then(|| {
        shard.leaving.remove(key);
        shard.remove(hash, key)
    });
    drop(shard);
    drop(held);
    drop(removed);
    Some(is_same)
}
