use std::pin::pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::sleep;

use crate::replicas::{WERE_THERE, change_replicas, new_name, write_request, write_select};
use crate::{PIECE, hold};

const SIZE: usize = 10 * 1024 * 1024;
const PING_PAUSE: Duration = Duration::from_secs(10);

static IS_ON: AtomicBool = AtomicBool::new(false);
static BACKLOG: Mutex<Option<Backlog>> = Mutex::new(None);
static CHANGED: Notify = Notify::const_new();

struct Backlog {
    id: String,
    ring: Vec<u8>,
    next: u64,
    database: Option<usize>,
}

pub struct State {
    pub id: String,
    pub first: u64,
    pub last: u64,
    pub database: Option<usize>,
}

impl Backlog {
    fn new() -> Backlog {
        Backlog {
            id: new_name(),
            ring: vec![0; SIZE],
            next: 1,
            database: None,
        }
    }

    fn first(&self) -> u64 {
        self.next.saturating_sub(self.ring.len() as u64).max(1)
    }

    fn place(&self, offset: u64) -> usize {
        (offset % self.ring.len() as u64) as usize
    }

    fn select(&mut self, database: usize) {
        if self.database != Some(database) {
            let mut bytes = Vec::new();
            write_select(database, &mut bytes);
            self.push(&bytes);
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.next += bytes.len() as u64;
        let kept = &bytes[bytes.len().saturating_sub(self.ring.len())..];
        let place = self.place(self.next - kept.len() as u64);
        let (head, tail) = kept.split_at(kept.len().min(self.ring.len() - place));
        self.ring[place..][..head.len()].copy_from_slice(head);
        self.ring[..tail.len()].copy_from_slice(tail);
    }

    fn read(&self, from: u64, bytes: &mut Vec<u8>) -> Option<()> {
        (self.first()..=self.next).contains(&from).then_some(())?;
        let count = (self.next - from).min(PIECE as u64) as usize;
        let place = self.place(from);
        let head = count.min(self.ring.len() - place);
        bytes.extend(&self.ring[place..][..head]);
        bytes.extend(&self.ring[..count - head]);
        Some(())
    }
}

pub fn is_on() -> bool {
    IS_ON.load(Relaxed)
}

pub fn turn_on() {
    WERE_THERE.store(true, Relaxed);
    change_replicas(|_| start());
}

fn start() {
    let mut backlog = hold(&BACKLOG);
    if backlog.is_none() {
        let new = Backlog::new();
        tokio::spawn(ping(new.id.clone()));
        *backlog = Some(new);
        IS_ON.store(true, Relaxed);
    }
}

pub fn turn_off() {
    *hold(&BACKLOG) = None;
    IS_ON.store(false, Relaxed);
    CHANGED.notify_waiters();
}

pub fn add(databases: Option<[usize; 2]>, bytes: &[u8]) {
    if !is_on() {
        return;
    }
    if let Some(backlog) = &mut *hold(&BACKLOG) {
        if let Some([first, last]) = databases {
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

pub fn last() -> Option<u64> {
    hold(&BACKLOG).as_ref().map(|backlog| backlog.next - 1)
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

async fn ping(id: String) {
    let mut bytes = Vec::new();
    write_request(&[b"PING"], &mut bytes);
    loop {
        sleep(PING_PAUSE).await;
        let mut backlog = hold(&BACKLOG);
        let Some(same) = backlog.as_mut().filter(|backlog| backlog.id == id) else {
            return;
        };
        same.push(&bytes);
        drop(backlog);
        CHANGED.notify_waiters();
    }
}
