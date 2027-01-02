use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use tokio::sync::Notify;
use tokio::time::timeout;

use crate::measures::hold;
use crate::{Key, Locks, Transaction, commands, database_count, failover, keys, parse_number};
use crate::{replicas, scripts};

const LONGEST: i64 = 1 << 42;
const NOT_A_TIME: &str = "-ERR timeout is not an integer or out of range\r\n";
const NEGATIVE: &str = "-ERR timeout is negative\r\n";
const WRONG_MODE: &str = "-ERR CLIENT PAUSE mode must be WRITE or ALL\r\n";

static IS_ON: AtomicBool = AtomicBool::new(false);
static PAUSE: Mutex<Option<Pause>> = Mutex::new(None);
static ENDED: Notify = Notify::const_new();
static WAITING: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy)]
struct Pause {
    end: Instant,
    holds_all: bool,
}

struct Counted;

impl Drop for Counted {
    fn drop(&mut self) {
        WAITING.fetch_sub(1, Relaxed);
    }
}

fn find() -> Option<Pause> {
    if !IS_ON.load(Relaxed) {
        return None;
    }
    let mut pause = hold(&PAUSE);
    *pause = pause.filter(|pause| pause.end > Instant::now());
    IS_ON.store(pause.is_some(), Relaxed);
    *pause
}

#[inline(always)]
pub fn is_on() -> bool {
    IS_ON.load(Relaxed) && find().is_some()
}

pub fn waiting() -> usize {
    WAITING.load(Relaxed)
}

pub fn start(words: &[Key]) -> Result<(), &'static str> {
    let time = parse_number(&words[0], i64::MIN..=i64::MAX).ok_or(NOT_A_TIME)?;
    (time >= 0).then_some(()).ok_or(NEGATIVE)?;
    let mode = words.get(1).filter(|_| words.len() == 2);
    let holds_all = match mode.map(|mode| mode.to_ascii_uppercase()) {
        None => true,
        Some(mode) if mode == b"ALL" => true,
        Some(mode) if mode == b"WRITE" => false,
        _ => return Err(WRONG_MODE),
    };
    let end = Instant::now() + Duration::from_millis(time.min(LONGEST) as u64);
    let before = find();
    *hold(&PAUSE) = Some(Pause {
        end: before.map_or(end, |before| before.end.max(end)),
        holds_all: holds_all || before.is_some_and(|before| before.holds_all),
    });
    IS_ON.store(true, Relaxed);
    Ok(())
}

pub fn end() {
    *hold(&PAUSE) = None;
    IS_ON.store(false, Relaxed);
    ENDED.notify_waiters();
}

// A command that saw no pause may not have locked its keys yet. It ends before its worker takes up
// another task.
async fn wait_for_workers() {
    let workers = scripts::WORKERS.get().into_iter().flatten();
    let turns: Vec<_> = workers.map(|worker| worker.spawn(async {})).collect();
    for turn in turns {
        let _ = turn.await;
    }
}

pub async fn wait_for_writes() {
    wait_for_workers().await;
    if replicas::were_there() {
        drop(failover::hold_writes().await);
    } else {
        keys::lock_everything(database_count(), &mut Locks::new(0));
    }
}

pub fn holds(request: &[Key], transaction: Option<&Transaction>) -> bool {
    let Some(pause) = find() else {
        return false;
    };
    let name = request[0].to_ascii_uppercase();
    if !commands::is_valid(&name, request) {
        return false;
    }
    let is_spread = |name: &[u8]| failover::SPREAD.contains(&name);
    let writes = match transaction {
        Some(open) if name == b"EXEC" => {
            let mut requests = open.requests.iter();
            requests.any(|(name, request)| {
                commands::changes_keys(name, request)
                    || is_spread(name)
                    || scripts::may_spread(name, request)
            })
        }
        _ => {
            commands::is_valid_write(&name, request)
                || is_spread(&name)
                || scripts::may_spread(&name, request)
        }
    };
    pause.holds_all || writes
}

pub async fn wait(request: &[Key], transaction: Option<&Transaction>) {
    WAITING.fetch_add(1, Relaxed);
    let _counted = Counted;
    loop {
        let ended = ENDED.notified();
        let left = find().map(|pause| pause.end.saturating_duration_since(Instant::now()));
        let Some(left) = left.filter(|_| holds(request, transaction)) else {
            return;
        };
        let _ = timeout(left, ended).await;
    }
}

pub fn describe() -> [(&'static str, String); 3] {
    let pause = find();
    let left = pause.map(|pause| pause.end.saturating_duration_since(Instant::now()));
    let actions = pause.map_or("none", |pause| {
        ["write", "all"][usize::from(pause.holds_all)]
    });
    let reason = ["none", "client_pause"][usize::from(pause.is_some())];
    let left = left.unwrap_or_default().as_millis();
    [
        ("paused_reason", reason.into()),
        ("paused_actions", actions.into()),
        ("paused_timeout_milliseconds", left.to_string()),
    ]
}
