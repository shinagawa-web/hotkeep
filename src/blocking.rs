use std::cell::RefCell;
use std::collections::BTreeSet;
use std::future::poll_fn;
use std::io::{self, ErrorKind};
use std::mem;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

use tokio::io::Interest;
use tokio::net::tcp::ReadHalf;
use tokio::sync::Notify;
use tokio::sync::futures::Notified;
use tokio::sync::oneshot::{self, Receiver, Sender};
use tokio::time::{sleep, timeout};

use crate::clients::{Client, Listed};
use crate::commands::find_shards;
use crate::measures::hold;
use crate::parts::Command;
use crate::repeated::Repeated;
use crate::replicas::{find_redirect, first_of, takes_writes};
use crate::sorted_set::read_float;
use crate::users::{self, User};
use crate::{
    Key, Locks, OUT_OF_MEMORY, Outcome, Table, events, hash_key, is_refused, keys, lists,
    lock_shard, now, parse_number, rights, sorted_set_algebra, stream_groups, streams,
    wrong_number,
};

const NOT_A_TIMEOUT: &str = "-ERR timeout is not a float or out of range\r\n";
const NOT_MILLISECONDS: &str = "-ERR timeout is not an integer or out of range\r\n";
pub const TOO_LONG: &str = "-ERR timeout is out of range\r\n";
const NEGATIVE: &str = "-ERR timeout is negative\r\n";
const NOTHING: [&[u8]; 3] = [b"$-1\r\n", b"*-1\r\n", b"_\r\n"];
pub const ROLE_CHANGED: &str = "-UNBLOCKED force unblock from blocking operation, \
    instance state changed (master -> replica?)\r\n";
pub const UNBLOCKED: &str = "-UNBLOCKED client unblocked via CLIENT UNBLOCK\r\n";
const LOOK_PAUSE: Duration = Duration::from_millis(100);

const KINDS: [&str; 4] = ["list", "zset", "group", "stream"];

static AWAITED_KEYS: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
static COUNTS: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];
static CHANGED: Notify = Notify::const_new();

thread_local! {
    static READY: RefCell<Vec<(usize, Key)>> = const { RefCell::new(Vec::new()) };
}

pub type Caller = Mutex<Option<Sender<Vec<u8>>>>;

pub struct Waiter {
    name: Key,
    request: Vec<Key>,
    keys: Vec<Key>,
    kind: &'static str,
    protocol: i64,
    database: usize,
    is_reader: bool,
    can_redirect: bool,
    caller: Arc<Caller>,
    listed: Arc<Listed>,
    user: Arc<User>,
}

pub struct Waiting {
    waiter: Arc<Waiter>,
    receiver: Receiver<Vec<u8>>,
    timeout: Duration,
    changed: Pin<Box<Notified<'static>>>,
}

impl Table {
    pub fn note_ready(&self, key: &[u8], kind: &str) {
        if let Some(waiters) = self.waiting.get(key) {
            let mut counts = KINDS.iter().zip(&COUNTS);
            let is_awaited = counts.any(|(known, count)| {
                let is_same = *known == kind || (*known, kind) == ("group", "stream");
                is_same && count.load(Relaxed) > 0
            });
            let ready = waiters.iter().take(is_awaited.into());
            let ready = ready.map(|waiter| (waiter.database, key.into()));
            READY.with_borrow_mut(|list| list.extend(ready));
        }
    }

    fn is_ready(&self, key: &[u8], waiter: &Waiter) -> bool {
        if waiter.kind == "group" {
            return self.has_news_for_group(key, &waiter.request);
        }
        let item = self.get(hash_key(key), key);
        item.is_some_and(|item| item.value().kind() == waiter.kind)
            && (waiter.kind != "stream" || self.has_new_entries(key, &waiter.request))
    }

    pub fn has_mover_to(&self, keys: &BTreeSet<Key>) -> bool {
        let mut waiters = self.waiting.values().flatten();
        waiters.any(|waiter| {
            let is_mover = [&b"BLMOVE"[..], b"BRPOPLPUSH"].contains(&&*waiter.name);
            is_mover && keys.contains(&waiter.request[2])
        })
    }

    fn change_waiters(&mut self, key: &Key, change: impl FnOnce(&mut Vec<Arc<Waiter>>)) {
        let waiters = self.waiting.entry(key.clone()).or_default();
        let before = count_key(waiters);
        change(waiters);
        let after = count_key(waiters);
        if waiters.is_empty() {
            self.waiting.remove(key);
        }
        for (count, (before, after)) in AWAITED_KEYS.iter().zip(before.into_iter().zip(after)) {
            count.fetch_add(after.wrapping_sub(before), Relaxed);
        }
    }

    fn first_waiter(&self, key: &[u8]) -> Option<Arc<Waiter>> {
        let mut waiters = self.waiting.get(key)?.iter();
        let first = waiters.find(|waiter| waiter.is_allowed() && self.is_ready(key, waiter))?;
        Some(first.clone())
    }
}

impl Waiter {
    fn describe_new_role(&self) -> String {
        let redirect = self.can_redirect.then(find_redirect).flatten();
        redirect.unwrap_or(ROLE_CHANGED.into())
    }

    fn is_allowed(&self) -> bool {
        self.kind == "stream" || takes_writes()
    }

    fn leave(self: &Arc<Waiter>, held: &mut Locks) -> Option<Sender<Vec<u8>>> {
        let sender = self.caller.lock().ok()?.take();
        for key in &self.keys {
            let mut table = lock_shard(hash_key(key), held)?;
            table.change_waiters(key, |waiters| {
                waiters.retain(|waiter| !Arc::ptr_eq(waiter, self));
            });
        }
        sender
    }
}

impl Waiting {
    pub async fn wait(mut self, input: &ReadHalf<'_>, replies: &mut Vec<u8>) -> io::Result<()> {
        let mut closed = pin!(notice_close(input));
        let mut served = pin!(self.receive());
        let reply = poll_fn(|context| match closed.as_mut().poll(context) {
            Poll::Ready(error) => Poll::Ready(Err(error)),
            Poll::Pending => served.as_mut().poll(context).map(Ok),
        });
        replies.extend(reply.await?);
        Ok(())
    }

    async fn receive(&mut self) -> Vec<u8> {
        let receiver = async { Some((&mut self.receiver).await) };
        let is_reader = self.waiter.is_reader;
        let changed = poll_fn(|context| match is_reader {
            true => Poll::Pending,
            false => self.changed.as_mut().poll(context).map(|()| None),
        });
        let served = match timeout(self.timeout, first_of(receiver, changed)).await {
            Ok(None) => return self.waiter.describe_new_role().into(),
            Ok(Some(served)) => served,
            Err(_) => {
                self.leave();
                (&mut self.receiver).await
            }
        };
        served.unwrap_or_else(|_| nothing(self.waiter.protocol).into())
    }

    fn leave(&self) {
        self.waiter.leave(&mut Locks::new(self.waiter.database));
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        count_of(self.waiter.kind).fetch_sub(1, Relaxed);
        self.leave();
    }
}

fn count_of(kind: &str) -> &'static AtomicUsize {
    let place = KINDS.iter().position(|known| *known == kind);
    &COUNTS[place.unwrap_or_default()]
}

fn count_key(waiters: &[Arc<Waiter>]) -> [usize; 2] {
    let for_group = waiters.iter().any(|waiter| waiter.kind == "group");
    [!waiters.is_empty(), for_group].map(usize::from)
}

pub fn awaited_keys() -> [usize; 2] {
    AWAITED_KEYS.each_ref().map(|count| count.load(Relaxed))
}

pub fn count() -> usize {
    COUNTS.iter().map(|count| count.load(Relaxed)).sum()
}

pub fn is_stream_awaited() -> bool {
    let kinds = ["group", "stream"];
    kinds.iter().any(|kind| count_of(kind).load(Relaxed) > 0)
}

pub fn note_changed_role() {
    CHANGED.notify_waiters();
}

pub fn changed_role() -> Notified<'static> {
    CHANGED.notified()
}

pub async fn notice_close(input: &ReadHalf<'_>) -> io::Error {
    loop {
        match input.ready(Interest::READABLE).await {
            Ok(ready) if !ready.is_read_closed() => sleep(LOOK_PAUSE).await,
            result => return result.err().unwrap_or(ErrorKind::UnexpectedEof.into()),
        }
    }
}

pub fn nothing(protocol: i64) -> &'static str {
    if protocol == 3 { "_\r\n" } else { "*-1\r\n" }
}

pub fn serve_ready() {
    while READY.with_borrow(|list| !list.is_empty()) {
        for (database, key) in READY.take() {
            while serve_first(database, &key).is_some() {}
            meet_waiters(database, &key);
        }
    }
}

pub fn send_away(
    slot: usize,
    keeps_readers: bool,
    reply: impl Fn(bool) -> String,
    held: &mut Locks,
) -> Option<()> {
    let table = lock_shard((slot as u64) << 32, held)?;
    let waiters = table.waiting.values().flatten();
    let waiters = waiters.filter(|waiter| !(keeps_readers && waiter.is_reader));
    let waiters: Vec<_> = waiters.cloned().collect();
    drop(table);
    for waiter in waiters {
        let reply = || reply(waiter.listed.is_v6());
        let _ = waiter.leave(held).map(|sender| sender.send(reply().into()));
    }
    Some(())
}

fn serve_first(database: usize, key: &[u8]) -> Option<()> {
    let hash = hash_key(key);
    let mut held = Locks::new(database);
    let waiter = lock_shard(hash, &mut held)?.first_waiter(key)?;
    let shards = find_shards(&waiter.name, &waiter.request)?;
    keys::lock(shards.list().into_iter(), &mut held)?;
    let is_ready = lock_shard(hash, &mut held)?.is_ready(key, &waiter);
    if is_ready {
        answer(&waiter, held)?;
    }
    Some(())
}

fn answer(waiter: &Arc<Waiter>, mut held: Locks) -> Option<()> {
    if let Some(sender) = waiter.leave(&mut held) {
        let mut reply = Vec::new();
        let (name, request) = (&waiter.name, &waiter.request);
        let user = users::find(&waiter.user.name);
        let error = user.and_then(|user| {
            let listed = &waiter.listed;
            rights::refuse_waiting(listed, &user, request, waiter.database)
        });
        if let Some(error) = error {
            reply.extend(error);
        } else if is_refused(name, request) {
            reply.extend(OUT_OF_MEMORY.as_bytes());
        } else {
            let command = Command::read(name, request, &mut held);
            let repeated = Repeated::read(name, request, &mut held);
            let watch = events::Watch::start(name, request, &mut held);
            try_now(name, request, waiter.protocol, &mut held, &mut reply)?;
            watch.into_iter().for_each(events::Watch::end);
            command.and_then(|command| command.note(name, &mut held, &reply));
            repeated.and_then(|repeated| repeated.note(&mut held));
        }
        drop(held);
        let _ = sender.send(reply);
    }
    Some(())
}

fn meet_waiters(database: usize, key: &[u8]) -> Option<()> {
    let mut held = Locks::new(database);
    let waiters = lock_shard(hash_key(key), &mut held)?
        .waiting
        .get(key)?
        .clone();
    for waiter in waiters.iter().filter(|waiter| waiter.is_allowed()) {
        let shards = find_shards(&waiter.name, &waiter.request)?;
        let mut held = Locks::new(database);
        keys::lock(shards.list().into_iter(), &mut held)?;
        if waiter.kind == "group" {
            stream_groups::meet(&waiter.request, &mut held);
        } else if waiter.kind == "stream"
            && streams::meets_another_type(key, &waiter.keys, &mut held)
        {
            answer(waiter, held)?;
        }
    }
    Some(())
}

fn try_now(
    name: &[u8],
    request: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<bool> {
    let start = replies.len();
    let last = request.len() - 1;
    match name {
        b"BLPOP" | b"BRPOP" => {
            let in_front = name == b"BLPOP";
            lists::pop_from(&request[1..last], in_front, None, protocol, held, replies)?
        }
        b"BLMOVE" | b"BRPOPLPUSH" => {
            let ends: [&[u8]; 2] = match name {
                b"BLMOVE" => [&request[3], &request[4]],
                _ => [b"RIGHT", b"LEFT"],
            };
            lists::move_value([&request[1], &request[2]], ends, protocol, held, replies)?
        }
        b"BLMPOP" => lists::pop_first(&request[2], &request[3..], protocol, held, replies)?,
        b"XREAD" => streams::read_new(request, protocol, held, replies)?,
        b"XREADGROUP" => stream_groups::read_new(request, protocol, held, replies)?,
        b"BZMPOP" => sorted_set_algebra::pop_first(&request[2..], protocol, held, replies)?,
        _ => {
            let (keys, reversed) = (&request[1..last], name == b"BZPOPMAX");
            sorted_set_algebra::pop_from(keys, reversed, None, protocol, held, replies)?
        }
    }
    Some(!NOTHING.contains(&&replies[start..]))
}

fn read<'a>(
    name: &[u8],
    request: &'a [Key],
) -> Outcome<(&'a [Key], &'static str, Option<Duration>)> {
    let last = request.len() - 1;
    let (keys, kind, timeout) = match name {
        b"XREAD" | b"XREADGROUP" => {
            let read = streams::read_streams(name, request)?;
            let kind = if name == b"XREAD" { "stream" } else { "group" };
            return Ok((read.keys, kind, read.timeout));
        }
        b"BLPOP" | b"BRPOP" => (&request[1..last], "list", last),
        b"BLMOVE" => {
            lists::read_ends([&request[3], &request[4]])?;
            (&request[1..2], "list", last)
        }
        b"BRPOPLPUSH" => (&request[1..2], "list", last),
        b"BLMPOP" => (lists::read_pop(&request[2], &request[3..])?.0, "list", 1),
        b"BZMPOP" => (sorted_set_algebra::read_pop(&request[2..])?.0, "zset", 1),
        _ => (&request[1..last], "zset", last),
    };
    Ok((keys, kind, Some(read_timeout(&request[timeout])?)))
}

fn read_timeout(text: &[u8]) -> Outcome<Duration> {
    check_timeout((read_float(text).ok_or(NOT_A_TIMEOUT)? * 1000.0).ceil())
}

pub fn read_milliseconds(text: &[u8]) -> Outcome<Duration> {
    let time = parse_number(text, i64::MIN..=i64::MAX).ok_or(NOT_MILLISECONDS)?;
    check_timeout(time as f64)
}

fn check_timeout(time: f64) -> Outcome<Duration> {
    if time < 0.0 {
        Err(NEGATIVE)
    } else if time >= (i64::MAX - now()) as f64 {
        Err(TOO_LONG)
    } else if time == 0.0 {
        Ok(Duration::MAX)
    } else {
        Ok(Duration::from_millis(time as u64))
    }
}

pub fn run(
    name: &[u8],
    request: &mut [Key],
    client: &mut Client,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let Some(shards) = find_shards(name, request) else {
        wrong_number(name, replies);
        return Some(());
    };
    let (keys, kind, timeout) = match read(name, request) {
        Ok(read) => read,
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    keys::lock(shards.list().into_iter(), held)?;
    let start = replies.len();
    if try_now(name, request, client.protocol, held, replies)? || held.in_multi {
        return Some(());
    }
    let Some(timeout) = timeout else {
        return Some(());
    };
    let keys = keys.to_vec();
    replies.truncate(start);
    if name == b"XREAD" {
        streams::set_ends(request, keys.len(), held)?;
    }
    let (sender, receiver) = oneshot::channel();
    let waiter = Arc::new(Waiter {
        name: name.into(),
        keys,
        request: request.iter_mut().map(mem::take).collect(),
        kind,
        protocol: client.protocol,
        database: held.database,
        listed: client.listed.clone(),
        user: client.user.clone(),
        is_reader: client.is_reading && kind == "stream",
        can_redirect: client.listed.can_redirect(),
        caller: Arc::new(Mutex::new(Some(sender))),
    });
    client.listed.note_caller(&waiter.caller);
    hold(&waiter.caller).take_if(|_| client.listed.is_killed());
    for key in &waiter.keys {
        let mut table = lock_shard(hash_key(key), held)?;
        table.change_waiters(key, |waiters| waiters.push(waiter.clone()));
    }
    count_of(kind).fetch_add(1, Relaxed);
    client.waiting = Some(Waiting {
        waiter,
        receiver,
        timeout,
        changed: Box::pin(changed_role()),
    });
    Some(())
}
