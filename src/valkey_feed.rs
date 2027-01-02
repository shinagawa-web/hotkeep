use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::mem;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use tokio::io::AsyncReadExt;
use tokio::sync::Notify;
use tokio::task::yield_now;

use crate::backlog::{self, State};
use crate::clients::{Client, Queued, REPLICA, is_first_end};
use crate::commands::{self, Shards};
use crate::counts::{self, REFUSED_SYNCS, SHORT_SYNCS, WHOLE_SYNCS};
use crate::reader::Reader;
use crate::replicas::{
    CONFIRMED, choose_packets, end_when_silent, first_of, new_name, show_once, write_request,
};
use crate::valkey_format::{WRITES_SUMS, add_up};
use crate::valkey_writer::{find_kind, write_content, write_length, write_text};
use crate::{
    DATABASES, Item, Key, Locks, NEVER, Outcome, PIECE, REQUEST_LIMIT, Result, SHARDS, Table,
    database_count, find_shard, find_table, functions, hash_key, hold, keys, limits, now,
    parse_number, read_buffered, read_request, send, shard_count, writer, wrong_number,
};

const START: &[u8] = b"VALKEY081";
const NOTE: u8 = 0xfa;
const LIBRARY: u8 = 0xf5;
const END_IN_MILLISECONDS: u8 = 0xfc;
const DATABASE: u8 = 0xfe;
const LAST: u8 = 0xff;
const READ_TOGETHER: usize = 4 * 1024 * 1024;
const LEAST_FILLER: usize = 20;
const FILLERS: [&[u8]; 2] = [b"PING", b"TOUCH"];
const WRONG_COUNT: &str = "-ERR syntax error\r\n";
const UNKNOWN: &str = "-ERR Unrecognized REPLCONF option\r\n";
const PENDING_REPLIES: &str = "-ERR SYNC and PSYNC are invalid with pending output\r\n";
const BAD_OFFSET: &str = "-ERR value is not an integer or out of range\r\n";
const TOO_SLOW: &str = "the replica is too slow";
const BAD_NUMBER: &str = "a change has a wrong number of a database";

static COPYING: AtomicUsize = AtomicUsize::new(0);
static FOLLOWERS: Mutex<BTreeMap<u64, Follower>> = Mutex::new(BTreeMap::new());
static SIFTED: Mutex<BTreeMap<u64, Sifted>> = Mutex::new(BTreeMap::new());

#[derive(Default)]
pub struct Announced {
    host: Option<String>,
    port: Option<String>,
    takes_mark: bool,
    takes_id: bool,
}

#[derive(Default)]
pub struct Asked {
    id: Key,
    next: Option<u64>,
    takes_line: bool,
}

pub struct Follower {
    pub host: String,
    pub port: String,
    pub offset: u64,
    pub heard: i64,
    pub is_copied: bool,
}

struct Sifted {
    id: String,
    offsets: Range<u64>,
}

struct Listed(u64);

struct Copying;

struct Merge {
    client: u64,
    id: String,
    next: u64,
    raw: Vec<u8>,
    ready: Vec<u8>,
    waiting: Arc<Queued>,
    debt: usize,
    copied: Vec<Option<u64>>,
    last: Option<u64>,
    is_plain: bool,
    database: usize,
    names: Vec<usize>,
    emptied: Vec<bool>,
}

struct Feed {
    client: u64,
    merge: Mutex<Merge>,
    added: Notify,
    confirmed: Notify,
}

struct Writer {
    bytes: Vec<u8>,
    summed: usize,
    sum: u64,
    spare: Option<Spare>,
}

struct Spare {
    name: String,
    file: File,
}

impl Copying {
    fn start() -> Copying {
        COPYING.fetch_add(1, Relaxed);
        Copying
    }
}

impl Drop for Copying {
    fn drop(&mut self) {
        COPYING.fetch_sub(1, Relaxed);
    }
}

impl Drop for Listed {
    fn drop(&mut self) {
        hold(&FOLLOWERS).remove(&self.0);
        backlog::forget_place(self.0);
    }
}

impl Drop for Spare {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.name);
    }
}

pub fn is_copying() -> bool {
    COPYING.load(Relaxed) > 0
}

pub fn visit_followers(visit: impl FnMut(&Follower)) {
    hold(&FOLLOWERS).values().for_each(visit);
}

pub fn count_followers() -> usize {
    hold(&FOLLOWERS).len()
}

pub fn count_confirmed(offset: u64) -> usize {
    let followers = hold(&FOLLOWERS);
    let has_all = |follower: &&Follower| follower.is_copied && follower.offset >= offset;
    followers.values().filter(has_all).count()
}

pub fn count_good(first: i64) -> usize {
    let followers = hold(&FOLLOWERS);
    let is_good = |follower: &&Follower| follower.is_copied && follower.heard >= first;
    followers.values().filter(is_good).count()
}

impl Announced {
    fn note(&mut self, name: &[u8], value: &[u8]) -> Option<()> {
        let text = || String::from_utf8_lossy(value).into_owned();
        match name {
            b"listening-port" => self.port = Some(text()),
            b"ip-address" => self.host = Some(text()).filter(|host| !host.is_empty()),
            b"capa" => {
                self.takes_mark |= value.eq_ignore_ascii_case(b"eof");
                self.takes_id |= value.eq_ignore_ascii_case(b"psync2");
            }
            b"version" => {}
            _ => return None,
        }
        Some(())
    }
}

pub fn announce(request: &[Key], client: &mut Client, replies: &mut Vec<u8>) {
    let (pairs, rest) = request[1..].as_chunks::<2>();
    if pairs.is_empty() || !rest.is_empty() {
        return replies.extend(WRONG_COUNT.as_bytes());
    }
    for [name, value] in pairs {
        let name = name.to_ascii_lowercase();
        if name == b"ack" {
            return;
        }
        if client.announced.note(&name, value).is_none() {
            return replies.extend(UNKNOWN.as_bytes());
        }
    }
    replies.extend(b"+OK\r\n");
}

pub fn is_asking(name: &[u8]) -> bool {
    [&b"SYNC"[..], b"PSYNC"].contains(&name)
}

pub fn ask(name: &[u8], request: &[Key], client: &mut Client, replies: &mut Vec<u8>) {
    match (name, request) {
        (b"SYNC", [_]) | (b"PSYNC", [_, _, _, ..]) if !replies.is_empty() => {
            replies.extend(PENDING_REPLIES.as_bytes());
        }
        (b"SYNC", [_]) => client.asked = Some(Asked::default()),
        (b"PSYNC", [_, id, offset, ..]) => ask_to_go_on(id, offset, client, replies),
        _ => wrong_number(name, replies),
    }
}

fn ask_to_go_on(id: &Key, offset: &[u8], client: &mut Client, replies: &mut Vec<u8>) {
    match parse_number(offset, i64::MIN..=i64::MAX) {
        Some(offset) => {
            client.asked = Some(Asked {
                id: id.clone(),
                next: u64::try_from(offset).ok(),
                takes_line: true,
            });
        }
        None => replies.extend(BAD_OFFSET.as_bytes()),
    }
}

fn was_sifted(id: &str, offset: u64) -> bool {
    let sifted = hold(&SIFTED);
    let mut same = sifted.values().filter(|sifted| sifted.id == id);
    same.any(|sifted| sifted.offsets.contains(&offset))
}

impl Asked {
    fn find_next(&self, state: &State) -> Option<u64> {
        let next = self.next.filter(|_| *self.id == *state.id.as_bytes())?;
        let is_kept = (state.first..=state.last + 1).contains(&next);
        (is_kept && !was_sifted(&state.id, next - 1)).then_some(next)
    }
}

pub async fn feed(
    asked: Asked,
    client: &Client,
    input: &mut Reader<'_>,
    output: &mut writer::Writer<'_>,
) -> Result<()> {
    let host = input.socket().peer_addr()?.ip().to_string();
    client.listed.set(REPLICA, true);
    let announced = &client.announced;
    let follower = Follower {
        host: announced.host.clone().unwrap_or(host),
        port: announced.port.clone().unwrap_or_else(|| "0".into()),
        offset: 0,
        heard: 0,
        is_copied: false,
    };
    hold(&FOLLOWERS).insert(client.id, follower);
    let _listed = Listed(client.id);
    let copying = Copying::start();
    backlog::turn_on();
    wait_for_earlier().ok_or("a lock is lost")?;
    let state = backlog::state().ok_or("no list of changes")?;
    let next = asked.find_next(&state);
    let is_known = !asked.id.is_empty() && *asked.id != *b"?";
    counts::add(REFUSED_SYNCS, u64::from(is_known && next.is_none()));
    counts::add([WHOLE_SYNCS, SHORT_SYNCS][usize::from(next.is_some())], 1);
    let feed = Feed::new(client.id, &state);
    client.listed.note_messages(&hold(&feed.merge).waiting);
    if next.is_none() {
        choose_packets(input.socket().as_ref());
    }
    let writing = async {
        let Some(next) = next else {
            return feed
                .write_all(&state, asked.takes_line, client, copying, output)
                .await;
        };
        drop(copying);
        let id = [String::new(), format!(" {}", state.id)];
        let line = format!("+CONTINUE{}\r\n", id[usize::from(announced.takes_id)]);
        send(output, &mut line.into_bytes()).await?;
        output.is_to_replica = true;
        hold(&feed.merge).go_on_at(next);
        first_of(feed.write_waiting(output), feed.collect()).await
    };
    let confirms = asked.takes_line;
    let silent = end_when_silent(|| {
        let followers = hold(&FOLLOWERS);
        let follower = followers.get(&client.id)?;
        (confirms && follower.is_copied).then_some(follower.heard)
    });
    first_of(first_of(feed.read(input), silent), writing)
        .await
        .map_err(Into::into)
}

impl Feed {
    fn new(client: u64, state: &State) -> Feed {
        Feed {
            client,
            merge: Mutex::new(Merge::new(client, state)),
            added: Notify::new(),
            confirmed: Notify::new(),
        }
    }

    async fn read(&self, input: &mut Reader<'_>) -> io::Result<()> {
        loop {
            let request = read_request((&mut *input).take(REQUEST_LIMIT), true).await?;
            if let [name, word, offset, ..] = &*request
                && name.eq_ignore_ascii_case(b"REPLCONF")
                && word.eq_ignore_ascii_case(b"ACK")
            {
                let offset = parse_number(offset, 0..=i64::MAX).ok_or(ErrorKind::InvalidData)?;
                self.update(|follower| (follower.offset, follower.heard) = (offset as u64, now()));
                self.confirmed.notify_one();
                CONFIRMED.notify_waiters();
            } else if request.is_empty() {
                self.update(|follower| follower.heard = now());
            }
        }
    }

    fn update(&self, update: impl FnOnce(&mut Follower)) {
        hold(&FOLLOWERS).get_mut(&self.client).map(update);
    }

    async fn write_all(
        &self,
        state: &State,
        takes_line: bool,
        client: &Client,
        copying: Copying,
        output: &mut writer::Writer<'_>,
    ) -> io::Result<()> {
        hold(&self.merge).note_start();
        backlog::note_place(self.client, state.last + 1);
        backlog::forget_database();
        if takes_line {
            let line = format!("+FULLRESYNC {} {}\r\n", state.id, state.last);
            send(output, &mut line.into_bytes()).await?;
        }
        output.is_to_replica = true;
        let takes_mark = client.announced.takes_mark;
        let sending = async {
            self.write_file(state, takes_mark, output).await?;
            drop(copying);
            if takes_mark {
                self.confirmed.notified().await;
            }
            self.write_waiting(output).await
        };
        first_of(sending, self.collect()).await
    }

    async fn collect(&self) -> io::Result<()> {
        loop {
            let (id, next) = hold(&self.merge).find_place();
            backlog::note_place(self.client, next);
            let mut bytes = Vec::new();
            let read = backlog::wait_and_read(&id, next, &mut bytes).await;
            let read = read.and_then(|()| read_more(&id, next, &mut bytes));
            read.ok_or_else(|| io::Error::other(TOO_SLOW))?;
            self.take(next, &bytes)?;
            self.added.notify_one();
            yield_now().await;
        }
    }

    fn take(&self, next: u64, bytes: &[u8]) -> io::Result<()> {
        let mut merge = hold(&self.merge);
        if merge.find_place().1 == next {
            merge.take(bytes).map_err(|error| {
                show_once(&format!("a replica of Valkey has to start again: {error}"));
                io::Error::other(error)
            })?;
        }
        Ok(())
    }

    fn catch_up(&self, last: u64) -> io::Result<()> {
        loop {
            let (id, next) = hold(&self.merge).find_place();
            if next > last {
                return Ok(());
            }
            let mut bytes = Vec::new();
            read_more(&id, next, &mut bytes).ok_or(ErrorKind::Other)?;
            self.take(next, &bytes)?;
        }
    }

    async fn write_file(
        &self,
        state: &State,
        takes_mark: bool,
        output: &mut writer::Writer<'_>,
    ) -> io::Result<()> {
        let mark = new_name();
        let mut writer = Writer::new(takes_mark)?;
        if takes_mark {
            send(output, &mut format!("$EOF:{mark}\r\n").into_bytes()).await?;
        }
        writer.start(state)?;
        for shard in 0..shard_count() {
            self.copy(shard, &mut writer)?;
            if writer.bytes.len() >= PIECE {
                writer.pass(output).await?;
            }
            yield_now().await;
        }
        hold(&self.merge).end_copy();
        writer.bytes.push(LAST);
        writer.add_up();
        writer.bytes.extend(writer.sum.to_le_bytes());
        writer.summed = writer.bytes.len();
        writer.pass(output).await?;
        if let Some(spare) = writer.spare.take() {
            return spare.send(output).await;
        }
        send(output, &mut mark.into_bytes()).await
    }

    fn copy(&self, shard: usize, writer: &mut Writer) -> io::Result<()> {
        let held = lock_all(shard).ok_or(ErrorKind::Other)?;
        let last = backlog::last().ok_or(ErrorKind::Other)?;
        self.catch_up(last)?;
        let mut merge = hold(&self.merge);
        merge.copied[shard] = Some(last);
        for table in held.tables.values() {
            let database = table.number / SHARDS;
            if !merge.emptied[database] {
                writer.add_table(table, merge.names[database]);
            }
        }
        Ok(())
    }

    async fn write_waiting(&self, output: &mut writer::Writer<'_>) -> io::Result<()> {
        self.update(|follower| follower.is_copied = true);
        loop {
            let mut bytes = hold(&self.merge).take_ready();
            if bytes.is_empty() {
                self.added.notified().await;
            } else {
                send(output, &mut bytes).await?;
            }
        }
    }
}

fn wait_for_earlier() -> Option<()> {
    functions::texts()?;
    (0..shard_count()).try_for_each(|shard| lock_all(shard).map(drop))
}

fn read_more(id: &str, from: u64, bytes: &mut Vec<u8>) -> Option<()> {
    loop {
        let before = bytes.len();
        backlog::read(id, from + before as u64, bytes)?;
        if bytes.len() == before || bytes.len() >= READ_TOGETHER {
            return Some(());
        }
    }
}

fn lock_all(shard: usize) -> Option<Locks> {
    let numbers = || (0..database_count()).map(|database| database * SHARDS + shard);
    let count = || numbers().filter_map(find_table).count();
    loop {
        let mut held = Locks::default();
        keys::lock_tables(numbers().collect(), &mut held)?;
        if held.tables.numbers().count() == count() {
            return Some(held);
        }
    }
}

impl Merge {
    fn new(client: u64, state: &State) -> Merge {
        Merge {
            client,
            id: state.id.clone(),
            next: state.last + 1,
            raw: Vec::new(),
            ready: Vec::new(),
            waiting: Arc::default(),
            debt: 0,
            copied: vec![None; shard_count()],
            last: None,
            is_plain: false,
            database: state.database.unwrap_or(0),
            names: (0..DATABASES).collect(),
            emptied: vec![false; DATABASES],
        }
    }

    fn find_place(&self) -> (String, u64) {
        let next = self.next + self.raw.len() as u64;
        (self.id.clone(), next)
    }

    fn end_copy(&mut self) {
        self.last = self.copied.iter().copied().max().flatten();
        self.become_plain();
    }

    fn go_on_at(&mut self, next: u64) {
        self.next = next;
        self.is_plain = true;
    }

    fn take_ready(&mut self) -> Vec<u8> {
        let ready = mem::take(&mut self.ready);
        self.note_ready();
        ready
    }

    fn note_ready(&self) {
        self.waiting[0].store(usize::from(!self.ready.is_empty()), Relaxed);
        self.waiting[1].store(self.ready.len(), Relaxed);
    }

    fn take(&mut self, bytes: &[u8]) -> Outcome<()> {
        if self.is_plain {
            self.ready.extend(bytes);
            self.next += bytes.len() as u64;
        } else {
            self.raw.extend(bytes);
            self.sift()?;
        }
        self.note_ready();
        let is_short = self.ready.len() <= limits::most_waiting(limits::OF_REPLICA);
        let is_counted = !is_short && is_first_end(&self.waiting);
        counts::add(counts::TOO_SLOW, is_counted.into());
        is_short.then_some(()).ok_or(TOO_SLOW)
    }

    fn sift(&mut self) -> Outcome<()> {
        let raw = mem::take(&mut self.raw);
        let mut rest = &raw[..];
        let mut request = Vec::new();
        while let Some(length) = read_buffered(rest, &mut request) {
            let (bytes, after) = rest.split_at(length);
            self.pass(bytes, &request)?;
            self.next += length as u64;
            rest = after;
            request.clear();
        }
        self.raw = rest.to_vec();
        if self.debt >= LEAST_FILLER {
            write_filler(self.debt, &mut self.ready);
            self.debt = 0;
        }
        self.become_plain();
        Ok(())
    }

    fn become_plain(&mut self) {
        let is_past = self.last.is_some_and(|last| self.next > last);
        if is_past && self.debt == 0 && !self.is_plain {
            self.is_plain = true;
            self.note_end(self.next - 1);
            self.next += self.raw.len() as u64;
            self.ready.append(&mut self.raw);
        }
    }

    fn pass(&mut self, bytes: &[u8], request: &[Key]) -> Outcome<()> {
        let name = &*request[0];
        let shards = match name {
            b"PING" if self.debt > 0 => {
                self.debt += bytes.len();
                return Ok(());
            }
            b"SELECT" | b"SWAPDB" | b"FLUSHDB" | b"FLUSHALL" => {
                let count = [request.len(), 1][usize::from(name.starts_with(b"FLUSH"))];
                self.note_databases(name, &request[1..count])?;
                Vec::new()
            }
            b"PING" | b"MULTI" | b"EXEC" | b"FUNCTION" | b"PUBLISH" | b"SPUBLISH" | b"REPLCONF" => {
                Vec::new()
            }
            b"MSET" => {
                self.pass_texts(bytes, &request[1..]);
                return Ok(());
            }
            b"MSETEX" => {
                self.pass_texts_with_end(bytes, request);
                return Ok(());
            }
            _ => commands::find_shards(name, request).map_or(Vec::new(), Shards::list),
        };
        if shards.iter().any(|shard| self.has_change(*shard)) {
            self.debt += bytes.len();
        } else {
            self.ready.extend(bytes);
        }
        Ok(())
    }

    fn has_change(&self, shard: usize) -> bool {
        !self.emptied[self.database] && self.copied[shard].is_none_or(|copied| self.next <= copied)
    }

    fn note_databases(&mut self, name: &[u8], numbers: &[Key]) -> Outcome<()> {
        let read = |number: &Key| parse_number(number, 0..=DATABASES as i64 - 1);
        let numbers: Option<Vec<_>> = numbers.iter().map(read).collect();
        match (name, &*numbers.ok_or(BAD_NUMBER)?) {
            (b"SELECT", [number]) => self.database = *number as usize,
            (b"SWAPDB", [first, second]) => {
                self.names.swap(*first as usize, *second as usize);
                self.emptied.swap(*first as usize, *second as usize);
            }
            (b"FLUSHDB", _) => self.emptied[self.database] = true,
            _ => self.emptied.fill(true),
        }
        Ok(())
    }

    fn find_new<'a>(&self, texts: &'a [Key]) -> Vec<&'a [u8]> {
        let (pairs, _) = texts.as_chunks::<2>();
        let is_new = |[key, _]: &&[Key; 2]| !self.has_change(find_shard(hash_key(key)));
        let new = pairs.iter().filter(is_new).flatten();
        new.map(|word| &**word).collect()
    }

    fn pass_texts(&mut self, bytes: &[u8], texts: &[Key]) {
        let new = self.find_new(texts);
        self.pass_new(bytes, &[&b"MSET"[..]], &new, &[]);
    }

    fn pass_texts_with_end(&mut self, bytes: &[u8], request: &[Key]) {
        let count = parse_number(&request[1], 1..=i64::MAX).unwrap_or_default() as usize;
        let (texts, options) = request[2..].split_at(2 * count);
        let new = self.find_new(texts);
        let count = (new.len() / 2).to_string();
        self.pass_new(bytes, &[b"MSETEX", count.as_bytes()], &new, options);
    }

    fn pass_new(&mut self, bytes: &[u8], start: &[&[u8]], new: &[&[u8]], options: &[Key]) {
        let before = self.ready.len();
        if !new.is_empty() {
            let options: Vec<_> = options.iter().map(|word| &**word).collect();
            write_request(&[start, new, &options].concat(), &mut self.ready);
        }
        self.debt += bytes.len() - (self.ready.len() - before);
    }

    fn note_start(&self) {
        let mut sifted = hold(&SIFTED);
        sifted.retain(|_, sifted| sifted.id == self.id);
        let entry = Sifted {
            id: self.id.clone(),
            offsets: self.next - 1..u64::MAX,
        };
        sifted.insert(self.client, entry);
    }

    fn note_end(&self, end: u64) {
        if let Some(sifted) = hold(&SIFTED).get_mut(&self.client) {
            sifted.offsets.end = end;
        }
    }
}

impl Drop for Merge {
    fn drop(&mut self) {
        if !self.is_plain {
            self.note_end(self.last.unwrap_or(0).max(self.next - 1));
        }
    }
}

fn write_filler(length: usize, bytes: &mut Vec<u8>) {
    let fits = |name: &&'static [u8]| {
        let rest = length.checked_sub(b"*2\r\n$4\r\n\r\n$\r\n\r\n".len() + name.len())?;
        let digits = 1..=rest.checked_ilog10()? as usize + 1;
        let mut lengths = digits.filter_map(|digits| Some((digits, rest.checked_sub(digits)?)));
        let is_right = |(digits, text): &(usize, usize)| text.to_string().len() == *digits;
        lengths.find(is_right).map(|(_, text)| (*name, text))
    };
    if let Some((name, text)) = FILLERS.iter().find_map(fits) {
        write_request(&[name, &vec![b'0'; text]], bytes);
    }
}

impl Writer {
    fn new(takes_mark: bool) -> io::Result<Writer> {
        Ok(Writer {
            bytes: Vec::new(),
            summed: 0,
            sum: 0,
            spare: (!takes_mark).then(Spare::new).transpose()?,
        })
    }

    fn start(&mut self, state: &State) -> io::Result<()> {
        self.bytes.extend(START);
        self.note(b"valkey-ver", b"9.2.2");
        let database = state.database.unwrap_or(0).to_string();
        self.note(b"repl-stream-db", database.as_bytes());
        for text in functions::texts().ok_or(ErrorKind::Other)? {
            self.bytes.push(LIBRARY);
            write_text(&text, &mut self.bytes);
        }
        Ok(())
    }

    fn note(&mut self, name: &[u8], value: &[u8]) {
        self.bytes.push(NOTE);
        write_text(name, &mut self.bytes);
        write_text(value, &mut self.bytes);
    }

    fn add_table(&mut self, table: &Table, database: usize) {
        if !table.rows.items.is_empty() {
            self.bytes.push(DATABASE);
            write_length(database as u64, &mut self.bytes);
            table.rows.items.iter().for_each(|item| self.add_item(item));
        }
    }

    fn add_item(&mut self, item: &Item) {
        let start = self.bytes.len();
        if item.expiry() != NEVER {
            self.bytes.push(END_IN_MILLISECONDS);
            self.bytes.extend(item.expiry().max(1).to_le_bytes());
        }
        let written = find_kind(item.value()).and_then(|kind| {
            self.bytes.push(kind);
            write_text(item.key(), &mut self.bytes);
            write_content(item.value(), &mut self.bytes)
        });
        if let Err(error) = written {
            self.bytes.truncate(start);
            show_once(&format!("a key is not in the copy: {}", error.trim_end()));
        }
    }

    fn add_up(&mut self) {
        if WRITES_SUMS.load(Relaxed) {
            self.sum = add_up(self.sum, &self.bytes[self.summed..]);
        }
        self.summed = self.bytes.len();
    }

    async fn pass(&mut self, output: &mut writer::Writer<'_>) -> io::Result<()> {
        self.add_up();
        self.summed = 0;
        match &mut self.spare {
            Some(spare) => {
                spare.file.write_all(&self.bytes)?;
                self.bytes.clear();
                Ok(())
            }
            None => send(output, &mut self.bytes).await,
        }
    }
}

impl Spare {
    fn new() -> io::Result<Spare> {
        let name = format!("hotkeep.copy.{}", new_name());
        let file = File::create_new(&name)?;
        Ok(Spare { name, file })
    }

    async fn send(&self, output: &mut writer::Writer<'_>) -> io::Result<()> {
        let mut file = File::open(&self.name)?;
        let length = file.metadata()?.len();
        send(output, &mut format!("${length}\r\n").into_bytes()).await?;
        loop {
            let mut bytes = vec![0; PIECE];
            let count = file.read(&mut bytes)?;
            if count == 0 {
                return Ok(());
            }
            bytes.truncate(count);
            send(output, &mut bytes).await?;
            yield_now().await;
        }
    }
}
