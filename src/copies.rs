use std::ops::Range;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use tokio::sync::{Mutex as Turns, MutexGuard as Turn};

use crate::clients::Client;
use crate::replicas::Arrived;
use crate::valkey_file::Entry;
use crate::{
    BESIDE, DATA, DATABASES, Key, Locks, blocking, database_count, hash_key, hold, keys,
    lock_shard, migrate, open, parse_number, replicas, run,
};

static TURNS: Turns<()> = Turns::const_new(());
static LEFT: Mutex<Option<Turn<'static, ()>>> = Mutex::new(None);
static IS_USED: AtomicBool = AtomicBool::new(false);

pub struct Copy {
    turn: Option<Turn<'static, ()>>,
    functions: Vec<Vec<Key>>,
    arrived: Arrived,
}

impl Copy {
    pub async fn start(client: &mut Client) -> Copy {
        let turn = Some(TURNS.lock().await);
        IS_USED.store(true, Relaxed);
        open(BESIDE);
        client.database = BESIDE;
        Copy {
            turn,
            functions: Vec::new(),
            arrived: Arrived::new(BESIDE),
        }
    }

    pub fn add(&mut self, request: Vec<Key>, round: u64, client: &mut Client) -> Option<()> {
        match &**request.first()? {
            b"MULTI" | b"EXEC" => {}
            b"SELECT" => {
                let last = database_count() as i64 - 1;
                let database = BESIDE + parse_number(request.get(1)?, 0..=last)? as usize;
                if database != client.database {
                    self.arrived.apply(round, client)?;
                    open(database);
                    client.database = database;
                    self.arrived = Arrived::new(database);
                }
            }
            b"FUNCTION" => self.functions.push(request),
            _ => self.arrived.take(request, round, client)?,
        }
        Some(())
    }

    pub fn put(&mut self, entry: Entry) -> Option<()> {
        let database = BESIDE + entry.database as usize;
        open(database);
        let hash = hash_key(&entry.key);
        let mut held = Locks::new(database);
        let mut shard = lock_shard(hash, &mut held)?;
        let frequency = entry.frequency.map(i64::from);
        let used = migrate::find_used(entry.idle.map(|idle| idle as i64), frequency);
        shard.insert(hash, entry.key.clone(), entry.value, entry.expiry);
        if let Some(used) = used
            && let Some(item) = shard.get(hash, &entry.key)
        {
            item.used.store(used, Relaxed);
        }
        Some(())
    }

    pub fn finish(mut self, round: u64, client: &mut Client) -> Option<()> {
        self.arrived.apply(round, client)?;
        client.database -= BESIDE;
        let databases = (0..database_count()).filter(|database| is_opened(*database));
        let databases: Vec<_> = databases.collect();
        for database in &databases {
            open(*database);
            open(BESIDE + database);
        }
        let mut held = Locks::new(client.database);
        held.in_multi = true;
        keys::lock_everything(DATABASES, &mut held)?;
        replicas::is_current(round).then_some(())?;
        replicas::send_all_away();
        for mut request in self.functions.drain(..) {
            let mut reply = Vec::new();
            run(b"FUNCTION", &mut request, client, &mut held, &mut reply)?;
            replicas::note_reply(b"FUNCTION", &reply)?;
        }
        for database in databases {
            keys::exchange(database, BESIDE + database, &mut held)?;
        }
        drop(held);
        blocking::serve_ready();
        Some(())
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        *hold(&LEFT) = self.turn.take();
    }
}

fn is_opened(database: usize) -> bool {
    [database, BESIDE + database]
        .iter()
        .any(|database| DATA[*database].get().is_some())
}

pub fn is_beside(database: usize) -> bool {
    database >= BESIDE
}

pub fn holds_data() -> bool {
    replicas::is_following() || IS_USED.load(Relaxed)
}

pub fn databases_beside(database: usize) -> Range<usize> {
    let first = database / BESIDE * BESIDE;
    first..first + database_count()
}

pub fn put_beside(database: usize, databases: [usize; 2]) -> [usize; 2] {
    let first = database / BESIDE * BESIDE;
    databases.map(|database| {
        open(first + database);
        first + database
    })
}

pub fn free_left() {
    let left = hold(&LEFT).take();
    if left.is_some() {
        let mut held = Locks::new(BESIDE);
        keys::remove_all(b"FLUSHALL", &[], &mut held, &mut Vec::new());
        IS_USED.store(false, Relaxed);
    }
}
