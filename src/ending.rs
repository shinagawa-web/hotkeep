use std::io;
use std::process;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicUsize, Ordering::Relaxed};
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
use crate::{
    Key, LOCK_PAUSE, Outcome, SYNTAX_ERROR, failover, hold, listening, now, pid_file, replicas,
    scripts,
};

const NO_SHUTDOWN: &str = "-ERR No shutdown in progress.\r\n";
const ABORTED_REPLY: &[u8] = b"-ERR Errors trying to SHUTDOWN. Check logs.\r\n";
const LONGEST_WAIT: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);
const TURNS: usize = 8;
pub const SIGNALS: [&str; 2] = ["shutdown-on-sigint", "shutdown-on-sigterm"];
pub const CHOICES: [&str; 5] = ["default", "save", "nosave", "now", "force"];
const SAVES: u8 = 1 << 1;
const LEAVES: u8 = 1 << 2;
const HURRIES: u8 = 1 << 3;
const FORCES: u8 = 1 << 4;
const INTERRUPT: usize = 0;
const WRONG_CHOICE: &str =
    "argument(s) must be one of the following: default, save, nosave, now, force";
const BOTH_CHOICES: &str = "shutdown options SAVE and NOSAVE can't be used simultaneously";

static CHOSEN: [AtomicU8; 2] = [const { AtomicU8::new(0) }; 2];
static PENDING: AtomicUsize = AtomicUsize::new(0);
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
            listening::remove_unix_socket();
            pid_file::remove();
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

pub fn read_choice(value: &[u8]) -> Outcome<u8> {
    let bit_of = |word: &[u8]| {
        let is_one = |choice: &&str| word.eq_ignore_ascii_case(choice.as_bytes());
        let place = CHOICES.iter().position(is_one)?;
        Some((1 << place) & !1)
    };
    let mut words = value.split(|byte| *byte == b' ');
    let chosen = words.try_fold(0, |chosen, word| Some(chosen | bit_of(word)?));
    let chosen = chosen.ok_or(WRONG_CHOICE)?;
    let is_mixed = chosen & SAVES > 0 && chosen & LEAVES > 0;
    (!is_mixed).then_some(chosen).ok_or(BOTH_CHOICES)
}

pub fn choose(setting: usize, chosen: u8) {
    CHOSEN[setting].store(chosen, Relaxed);
}

pub fn show_choice(name: &str) -> String {
    let setting = usize::from(name != SIGNALS[INTERRUPT]);
    let chosen = CHOSEN[setting].load(Relaxed).max(1);
    let words = CHOICES.iter().enumerate();
    let words = words.filter(|(place, _)| (chosen >> place) & 1 > 0);
    words.map(|(_, word)| *word).collect::<Vec<_>>().join(" ")
}

async fn end_as_chosen(setting: usize) {
    let chosen = CHOSEN[setting].load(Relaxed);
    let ending = Ending {
        gives_way: false,
        saves: chosen & SAVES > 0 || chosen & LEAVES == 0 && saving::has_points(),
        forces: chosen & FORCES > 0,
        waits: chosen & HURRIES == 0,
    };
    ending.run(&mut Vec::new()).await;
    PENDING.fetch_sub(1, Relaxed);
}

pub fn end_on_signal() -> io::Result<()> {
    let kinds = [SignalKind::interrupt(), SignalKind::terminate()];
    for (setting, kind) in kinds.into_iter().enumerate() {
        let mut asked = signal(kind)?;
        tokio::spawn(async move {
            loop {
                asked.recv().await;
                let is_second = PENDING.fetch_add(1, Relaxed) > 0;
                if setting == INTERRUPT && is_second {
                    process::exit(1);
                }
                let ending = tokio::spawn(end_as_chosen(setting));
                if setting != INTERRUPT {
                    let _ = ending.await;
                }
            }
        });
    }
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
