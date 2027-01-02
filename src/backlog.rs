use std::collections::{BTreeMap, VecDeque};
use std::pin::pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::task::AbortHandle;
use tokio::time::sleep;

use crate::measures::{BACKLOG_SIZE, BACKLOG_TIME, PING_PERIOD, SETTINGS};
use crate::replicas::{change_replicas, new_name, note_there, write_request, write_select};
use crate::valkey_feed::count_followers;
use crate::{PIECE, hold};

const LEAST_SIZE: usize = 16 * 1024;
const FIRST_ROOM: usize = 10 * 1024 * 1024;
const LIMIT: usize = 256 * 1024 * 1024;
const SECOND: Duration = Duration::from_secs(1);
const MULTI: &[u8] = b"*1\r\n$5\r\nMULTI\r\n";

static IS_ON: AtomicBool = AtomicBool::new(false);
static BACKLOG: Mutex<Option<Backlog>> = Mutex::new(None);
static CHANGED: Notify = Notify::const_new();

struct Backlog {
    id: String,
    kept: VecDeque<u8>,
    places: BTreeMap<u64, u64>,
    next: u64,
    database: Option<usize>,
    pings: AbortHandle,
}

pub struct State {
    pub id: String,
    pub first: u64,
    pub last: u64,
    pub database: Option<usize>,
}

impl Drop for Backlog {
    fn drop(&mut self) {
        self.pings.abort();
    }
}

impl Backlog {
    fn new() -> Backlog {
        Backlog {
            id: new_name(),
            kept: VecDeque::with_capacity(find_size().min(FIRST_ROOM)),
            places: BTreeMap::new(),
            next: 1,
            database: None,
            pings: tokio::spawn(tend()).abort_handle(),
        }
    }

    fn first(&self) -> u64 {
        self.next - self.kept.len() as u64
    }

    fn select(&mut self, database: usize) {
        if self.database != Some(database) {
            let mut bytes = Vec::new();
            write_select(database, &mut bytes);
            self.push(&bytes);
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        let size = find_size();
        let next = self.next + bytes.len() as u64;
        let oldest = self.places.values().min().map_or(u64::MAX, |place| *place);
        let first = next.saturating_sub(size as u64).min(oldest);
        let first = first.max(next.saturating_sub(LIMIT.max(size) as u64));
        let gone = first.saturating_sub(self.first()) as usize;
        let gone_before = gone.min(self.kept.len());
        self.kept.drain(..gone_before);
        if self.kept.len() <= size && self.kept.capacity() / 2 > size {
            self.kept.shrink_to(size);
        }
        self.kept.extend(&bytes[gone - gone_before..]);
        self.next = next;
    }

    fn read(&self, from: u64, bytes: &mut Vec<u8>) -> Option<()> {
        (self.first()..=self.next).contains(&from).then_some(())?;
        let start = (from - self.first()) as usize;
        let end = self.kept.len().min(start + PIECE);
        let (head, tail) = self.kept.as_slices();
        let middle = head.len();
        bytes.extend(&head[start.min(middle)..end.min(middle)]);
        bytes.extend(&tail[start.saturating_sub(middle)..end.saturating_sub(middle)]);
        Some(())
    }
}

pub fn memory() -> usize {
    let backlog = hold(&BACKLOG);
    backlog
        .as_ref()
        .map_or(0, |backlog| backlog.kept.capacity())
}

fn find_size() -> usize {
    (SETTINGS[BACKLOG_SIZE].get() as usize).max(LEAST_SIZE)
}

pub fn describe() -> [String; 4] {
    let size = find_size();
    let backlog = hold(&BACKLOG);
    let backlog = backlog.as_ref();
    let first = backlog.map_or(0, Backlog::first);
    let length = backlog.map_or(0, |backlog| backlog.kept.len());
    [
        format!("repl_backlog_active:{}", u8::from(backlog.is_some())),
        format!("repl_backlog_size:{size}"),
        format!("repl_backlog_first_byte_offset:{first}"),
        format!("repl_backlog_histlen:{length}"),
    ]
}

pub fn is_on() -> bool {
    IS_ON.load(Relaxed)
}

pub fn turn_on() {
    note_there();
    change_replicas(|_| start());
}

fn start() {
    let mut backlog = hold(&BACKLOG);
    if backlog.is_none() {
        *backlog = Some(Backlog::new());
        IS_ON.store(true, Relaxed);
    }
}

pub fn turn_off() {
    *hold(&BACKLOG) = None;
    IS_ON.store(false, Relaxed);
    CHANGED.notify_waiters();
}

pub fn add(databases: Option<[usize; 2]>, mut bytes: &[u8]) {
    if let Some(backlog) = &mut *hold(&BACKLOG) {
        if let Some([first, last]) = databases {
            if let Some(rest) = bytes.strip_prefix(MULTI) {
                backlog.push(MULTI);
                bytes = rest;
            }
            backlog.select(first);
            backlog.database = Some(last);
        }
        backlog.push(bytes);
    }
    CHANGED.notify_waiters();
}

pub fn state() -> Option<State> {
    let backlog = hold(&BACKLOG);
    let backlog = backlog.as_ref()?;
    Some(State {
        id: backlog.id.clone(),
        first: backlog.first(),
        last: backlog.next - 1,
        database: backlog.database,
    })
}

pub fn forget_database() {
    if let Some(backlog) = &mut *hold(&BACKLOG) {
        backlog.database = None;
    }
}

pub fn last() -> Option<u64> {
    hold(&BACKLOG).as_ref().map(|backlog| backlog.next - 1)
}

fn change(change: impl FnOnce(&mut BTreeMap<u64, u64>)) {
    if let Some(backlog) = &mut *hold(&BACKLOG) {
        change(&mut backlog.places);
    }
}

pub fn note_place(client: u64, next: u64) {
    change(|places| places.extend([(client, next)]));
}

pub fn forget_place(client: u64) {
    change(|places| places.retain(|id, _| *id != client));
}

pub fn ask_for_offsets() {
    let mut bytes = Vec::new();
    write_request(&[b"REPLCONF", b"GETACK", b"*"], &mut bytes);
    add(None, &bytes);
}

pub fn read(id: &str, from: u64, bytes: &mut Vec<u8>) -> Option<()> {
    let backlog = hold(&BACKLOG);
    let same = backlog.as_ref().filter(|backlog| backlog.id == id);
    same?.read(from, bytes)
}

pub async fn wait_and_read(id: &str, from: u64, bytes: &mut Vec<u8>) -> Option<()> {
    let length = bytes.len();
    loop {
        let mut changed = pin!(CHANGED.notified());
        changed.as_mut().enable();
        read(id, from, bytes)?;
        if bytes.len() > length {
            return Some(());
        }
        changed.await;
    }
}

async fn tend() {
    let mut bytes = Vec::new();
    write_request(&[b"PING"], &mut bytes);
    let mut alone = 0;
    for second in 1.. {
        sleep(SECOND).await;
        let is_alone = count_followers() == 0;
        alone = [0, alone + 1][usize::from(is_alone)];
        let most = SETTINGS[BACKLOG_TIME].get();
        if most > 0 && alone > most && end_alone() {
            return;
        }
        if !is_alone && second % SETTINGS[PING_PERIOD].get() == 0 {
            add(None, &bytes);
        }
    }
}

fn end_alone() -> bool {
    let end = |_: &mut _| {
        let is_alone = count_followers() == 0;
        if is_alone {
            turn_off();
        }
        is_alone
    };
    change_replicas(end).unwrap_or(false)
}
