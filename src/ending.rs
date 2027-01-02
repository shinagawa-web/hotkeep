use std::io;
use std::process;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{self, RecvTimeoutError::Disconnected, Sender};
use std::sync::{Mutex, PoisonError, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Notify, RwLockWriteGuard};
use tokio::task::{JoinHandle, spawn_blocking, yield_now};
use tokio::time::{sleep, timeout};

use crate::measures::{ENDING_TIME, SETTINGS};
use crate::saving::{self, NOT_SAVED, Saving};
use crate::{Key, LOCK_PAUSE, Outcome, SYNTAX_ERROR, failover, hold, now, replicas, scripts};

const NO_SHUTDOWN: &str = "-ERR No shutdown in progress.\r\n";
const ABORTED_REPLY: &[u8] = b"-ERR Errors trying to SHUTDOWN. Check logs.\r\n";
const LONGEST_WAIT: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);
const TURNS: usize = 8;

static WAITING: AtomicUsize = AtomicUsize::new(0);
static LAST_MOMENT: AtomicI64 = AtomicI64::new(0);
static ABORTED: Notify = Notify::const_new();
static IS_STOPPING: AtomicBool = AtomicBool::new(false);
static STOP: RwLock<()> = RwLock::new(());
static TURN: Mutex<()> = Mutex::new(());

type Held = RwLockWriteGuard<'static, ()>;

pub struct Ending {
    gives_way: bool,
    saves: bool,
    forces: bool,
    waits: bool,
}

impl Ending {
    pub fn read(words: &[Key], replies: &mut Vec<u8>) -> Outcome<Option<Ending>> {
        let words: Vec<_> = words.iter().map(|word| word.to_ascii_uppercase()).collect();
        let has = |wanted: &[u8]| words.iter().any(|word| word == wanted);
        let known: [&[u8]; 5] = [b"NOSAVE", b"SAVE", b"NOW", b"FORCE", b"ABORT"];
        let is_known = words.iter().all(|word| known.contains(&&**word));
        let is_mixed = has(b"SAVE") && has(b"NOSAVE") || has(b"ABORT") && words.len() > 1;
        (is_known && !is_mixed).then_some(()).ok_or(SYNTAX_ERROR)?;
        if has(b"ABORT") {
            abort()?;
            replies.extend(b"+OK\r\n");
            return Ok(None);
        }
        let gives_way = !has(b"NOSAVE");
        let is_refused = gives_way && scripts::is_busy();
        (!is_refused).then_some(()).ok_or(scripts::busy_reply())?;
        Ok(Some(Ending {
            gives_way,
            saves: has(b"SAVE") || gives_way && saving::has_points(),
            forces: has(b"FORCE"),
            waits: !has(b"NOW"),
        }))
    }

    pub async fn run(self, replies: &mut Vec<u8>) {
        let gives_way = self.gives_way;
        let mut held = Some(None);
        if self.waits && replicas::are_there() {
            held = wait_for_replicas().await;
        }
        if held.is_some() {
            let _ = spawn_blocking(move || self.end()).await;
        }
        let is_late = gives_way && scripts::is_busy();
        let failed = [NOT_SAVED.as_bytes(), scripts::busy_reply().as_bytes()][usize::from(is_late)];
        replies.extend([failed, ABORTED_REPLY][usize::from(held.is_none())]);
    }

    fn end(self) {
        let _turn = hold(&TURN);
        let held = STOP.write().unwrap_or_else(PoisonError::into_inner);
        IS_STOPPING.store(true, Relaxed);
        let stopped = stop_workers();
        let is_refused = self.gives_way && scripts::is_busy();
        let save = || Saving::start_instead().is_some_and(Saving::save);
        if !is_refused && (!self.saves || save() || self.forces) {
            process::exit(0);
        }
        IS_STOPPING.store(false, Relaxed);
        drop(held);
        while !stopped.iter().all(JoinHandle::is_finished) && !scripts::is_busy() {
            thread::sleep(LOCK_PAUSE);
        }
    }
}

pub fn is_stopping() -> bool {
    IS_STOPPING.load(Relaxed)
}

fn stop_workers() -> Vec<JoinHandle<()>> {
    let start = Instant::now();
    let (running, stopped) = mpsc::channel();
    let workers = scripts::WORKERS.get().into_iter().flatten();
    let tasks = workers.map(|worker| worker.spawn(stop(running.clone())));
    let tasks = tasks.collect();
    drop(running);
    while !scripts::is_busy()
        && start.elapsed() < LONGEST_WAIT
        && stopped.recv_timeout(PAUSE) != Err(Disconnected)
    {}
    tasks
}

async fn stop(running: Sender<()>) {
    for _ in 0..TURNS {
        yield_now().await;
    }
    drop(running);
    drop(STOP.read());
}

pub fn end_on_signal() -> io::Result<()> {
    let mut asked = signal(SignalKind::terminate())?;
    tokio::spawn(async move {
        loop {
            asked.recv().await;
            let ending = Ending {
                gives_way: false,
                saves: saving::has_points(),
                forces: false,
                waits: true,
            };
            ending.run(&mut Vec::new()).await;
        }
    });
    Ok(())
}

pub fn time_left() -> Option<i64> {
    let last = LAST_MOMENT.load(Relaxed);
    (last > 0 && WAITING.load(Relaxed) > 0).then(|| (last - now()).max(0))
}

fn abort() -> Outcome<()> {
    (WAITING.load(Relaxed) > 0)
        .then_some(())
        .ok_or(NO_SHUTDOWN)?;
    LAST_MOMENT.store(0, Relaxed);
    ABORTED.notify_waiters();
    Ok(())
}

async fn wait_for_replicas() -> Option<Option<Held>> {
    let aborted = ABORTED.notified();
    let longest = Duration::from_secs(SETTINGS[ENDING_TIME].get() as u64);
    LAST_MOMENT.store(now() + longest.as_millis() as i64, Relaxed);
    WAITING.fetch_add(1, Relaxed);
    let same = async { Some(timeout(longest, hold_until_same()).await.ok()) };
    let stopped = async {
        aborted.await;
        None
    };
    let held = replicas::first_of(same, stopped).await;
    WAITING.fetch_sub(1, Relaxed);
    held
}

async fn hold_until_same() -> Held {
    let held = failover::hold_writes().await;
    while replicas::are_behind() {
        sleep(PAUSE).await;
    }
    held
}
