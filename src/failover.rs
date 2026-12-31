use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use tokio::sync::futures::Notified;
use tokio::sync::{Notify, RwLock, RwLockReadGuard, RwLockWriteGuard};
use tokio::time::timeout;

use crate::replicas::{self, Address, change_primary, find_same, wait_until_same};
use crate::{
    Key, NOT_A_NUMBER, Outcome, SYNTAX_ERROR, Transaction, cluster, commands, parse_number, scripts,
};

const STATES: [&str; 3] = ["no-failover", "waiting-for-sync", "failover-in-progress"];
const NOT_IN_CLUSTER: &str = "-ERR FAILOVER not allowed in cluster mode.\r\n";
const RUNNING: &str = "-ERR FAILOVER already in progress.\r\n";
const NOT_RUNNING: &str = "-ERR No failover in progress.\r\n";
const IS_REPLICA: &str = "-ERR FAILOVER is not valid when server is a replica.\r\n";
const NO_REPLICAS: &str = "-ERR FAILOVER requires connected replicas.\r\n";
const NOT_A_REPLICA: &str = "-ERR FAILOVER target HOST and PORT is not a replica.\r\n";
const TOO_SMALL: &str = "-ERR FAILOVER timeout must be greater than 0\r\n";
const FORCE_NEEDS_MORE: &str =
    "-ERR FAILOVER with force option requires both a timeout and target HOST and IP.\r\n";
const SPREAD: [&[u8]; 3] = [b"PUBLISH", b"SPUBLISH", b"PFCOUNT"];

static STATE: AtomicUsize = AtomicUsize::new(0);
static WRITES: RwLock<()> = RwLock::const_new(());
static ABORTED: Notify = Notify::const_new();
static TAKEN: Notify = Notify::const_new();

#[derive(Default)]
struct Options {
    target: Option<Address>,
    limit: Option<Duration>,
    is_forced: bool,
}

pub async fn hold_writes() -> RwLockWriteGuard<'static, ()> {
    WRITES.write().await
}

pub async fn start_write(
    request: &[Key],
    transaction: Option<&Transaction>,
) -> Option<RwLockReadGuard<'static, ()>> {
    if !replicas::were_there() && !runs_script(&request[0]) {
        return None;
    }
    let name = request[0].to_ascii_uppercase();
    let is_write = match transaction {
        Some(open) => name == b"EXEC" && open.may_change(),
        None => {
            commands::is_valid_write(&name, request)
                || scripts::may_change(&name, request)
                || SPREAD.contains(&&*name)
        }
    };
    if is_write {
        Some(WRITES.read().await)
    } else {
        None
    }
}

pub fn runs_script(name: &[u8]) -> bool {
    let start = name.get(..4).unwrap_or_default();
    start.eq_ignore_ascii_case(b"EVAL") || start.eq_ignore_ascii_case(b"FCAL")
}

pub fn are_writes_wanted() -> bool {
    WRITES.try_read().is_err()
}

pub fn state() -> &'static str {
    STATES[STATE.load(Relaxed)]
}

pub fn is_running() -> bool {
    STATE.load(Relaxed) != 0
}

pub fn note_taken() {
    TAKEN.notify_waiters();
}

fn read_options(words: &[Key]) -> Outcome<Options> {
    let mut options = Options::default();
    let mut rest = words;
    while let [option, after @ ..] = rest {
        rest = match (&*option.to_ascii_uppercase(), after) {
            (b"TO", [host, port, rest @ ..]) if options.target.is_none() => {
                let port = parse_number(port, 0..=65535).ok_or(NOT_A_NUMBER)?;
                let host = String::from_utf8_lossy(host).into();
                options.target = Some((host, port as u16));
                rest
            }
            (b"TIMEOUT", [time, rest @ ..]) if options.limit.is_none() => {
                let time = parse_number(time, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
                (time > 0).then_some(()).ok_or(TOO_SMALL)?;
                options.limit = Some(Duration::from_millis(time as u64));
                rest
            }
            (b"FORCE", _) if !options.is_forced => {
                options.is_forced = true;
                after
            }
            _ => return Err(SYNTAX_ERROR),
        };
    }
    Ok(options)
}

fn start(words: &[Key]) -> Outcome<()> {
    (!cluster::is_on()).then_some(()).ok_or(NOT_IN_CLUSTER)?;
    if let [word] = words
        && word.eq_ignore_ascii_case(b"ABORT")
    {
        is_running().then_some(()).ok_or(NOT_RUNNING)?;
        ABORTED.notify_waiters();
        return Ok(());
    }
    let options = read_options(words)?;
    (!is_running()).then_some(()).ok_or(RUNNING)?;
    (!replicas::is_following())
        .then_some(())
        .ok_or(IS_REPLICA)?;
    replicas::are_there().then_some(()).ok_or(NO_REPLICAS)?;
    let has_both = options.target.is_some() && options.limit.is_some();
    (has_both || !options.is_forced)
        .then_some(())
        .ok_or(FORCE_NEEDS_MORE)?;
    if options.target.is_some() {
        find_same(&options.target, 0).ok_or(NOT_A_REPLICA)?;
    }
    let started = STATE.compare_exchange(0, 1, Relaxed, Relaxed);
    started.map_err(|_| RUNNING)?;
    tokio::spawn(change_roles(options, ABORTED.notified()));
    Ok(())
}

async fn change_roles(options: Options, aborted: Notified<'static>) {
    let _held = hold_writes().await;
    let change = async {
        let same = wait_until_same(&options.target, replicas::position());
        let same = timeout(options.limit.unwrap_or(Duration::MAX), same).await;
        let forced = options.target.clone().filter(|_| options.is_forced);
        if let Some(address) = same.ok().or(forced) {
            let taken = TAKEN.notified();
            STATE.store(2, Relaxed);
            change_primary(Some(address), true);
            taken.await;
        }
    };
    let abort = async {
        aborted.await;
        change_primary(None, false);
    };
    replicas::first_of(change, abort).await;
    STATE.store(0, Relaxed);
}

pub fn run(words: &[Key], replies: &mut Vec<u8>) {
    let started = start(words);
    replies.extend(
        started
            .map_or_else(|error| error, |()| "+OK\r\n")
            .as_bytes(),
    );
}
