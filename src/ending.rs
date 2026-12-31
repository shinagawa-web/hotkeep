use std::process;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use tokio::sync::{Notify, RwLockWriteGuard};
use tokio::time::{sleep, timeout};

use crate::saving::{After, Saving};
use crate::{Key, Outcome, SYNTAX_ERROR, failover, replicas, scripts};

const NO_SHUTDOWN: &str = "-ERR No shutdown in progress.\r\n";
const ABORTED_REPLY: &[u8] = b"-ERR Errors trying to SHUTDOWN. Check logs.\r\n";
const LONGEST_WAIT: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);

static WAITING: AtomicUsize = AtomicUsize::new(0);
static ABORTED: Notify = Notify::const_new();

type Held = RwLockWriteGuard<'static, ()>;

pub struct Ending {
    saving: Option<Saving>,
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
        let saving = has(b"SAVE").then(|| Saving::start(After::End));
        Ok(Some(Ending {
            saving: saving.transpose()?,
            waits: !has(b"NOW"),
        }))
    }

    pub async fn run(self, replies: &mut Vec<u8>) {
        let mut held = Some(None);
        if self.waits && replicas::are_there() {
            held = wait_for_replicas().await;
        }
        if self.waits && matches!(held, Some(None)) {
            let _ = timeout(LONGEST_WAIT, finish_scripts()).await;
        }
        match (&held, self.saving) {
            (None, _) => replies.extend(ABORTED_REPLY),
            (_, Some(saving)) => saving.run(replies).await,
            _ => process::exit(0),
        }
    }
}

fn abort() -> Outcome<()> {
    (WAITING.load(Relaxed) > 0)
        .then_some(())
        .ok_or(NO_SHUTDOWN)?;
    ABORTED.notify_waiters();
    Ok(())
}

async fn wait_for_replicas() -> Option<Option<Held>> {
    let aborted = ABORTED.notified();
    WAITING.fetch_add(1, Relaxed);
    let same = async { Some(timeout(LONGEST_WAIT, hold_until_same()).await.ok()) };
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

async fn finish_scripts() {
    let ended = async {
        let _held = failover::hold_writes().await;
        sleep(PAUSE).await;
    };
    let busy = async {
        while !scripts::is_busy() {
            sleep(PAUSE).await;
        }
    };
    replicas::first_of(ended, busy).await;
}
