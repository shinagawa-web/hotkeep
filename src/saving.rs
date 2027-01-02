use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, ErrorKind, Read, Write};
use std::iter::repeat_with;
use std::mem;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{
    AtomicBool, AtomicI64, AtomicU8, AtomicU64, Ordering::Acquire, Ordering::Relaxed,
    Ordering::Release,
};
use std::thread::{Builder, sleep};
use std::time::{Duration, Instant};

use tokio::task::spawn_blocking;

use crate::cluster::STOPS_WRITES;
use crate::measures::{LOAD_DELAY, SETTINGS};
use crate::{
    CHANGES, Key, LOCK_PAUSE, Locks, Outcome, Result, SHARDS, SYNTAX_ERROR, TURN, Table, create,
    database_count, find_shard, find_table, functions, hash_key, hold, keys, lock_table, now, open,
    removes_at_once, replicas, scripts, shard_count, values, wait_for,
};

const FILE: &str = "hotkeep.data";
const VERSION: &[u8; 8] = b"hotkeep1";
const DAMAGED: &str = "is damaged or of another version; move it away to start without its keys";
const RUNNING: &str = "-ERR Background save already in progress\r\n";
const NOT_RUNNING: &str = "-ERR Background saving is currently not in progress or scheduled\r\n";
const ONLY_CANCEL: &str = "-ERR Cancel cannot be combined with other options\r\n";
const STARTED: &[u8] = b"+Background saving started\r\n";
const SCHEDULED: &[u8] = b"+Background saving scheduled\r\n";
const UNSCHEDULED: &[u8] = b"+Scheduled background saving cancelled\r\n";
const CANCELLED: &[u8] = b"+Background saving cancelled\r\n";
pub const NOT_SAVED: &str = "-ERR The data could not be saved\r\n";
const NOT_LOADED: &str = "-ERR Error trying to load the RDB dump, check server logs.\r\n";
const BAD_RELOAD: &str =
    "-ERR DEBUG RELOAD only supports the MERGE, NOFLUSH and NOSAVE options.\r\n";

pub const NOT_KEPT: &str = "-MISCONF Valkey is configured to save RDB snapshots, but it's \
    currently unable to persist to disk. Commands that may modify the data set are disabled, \
    because this instance is configured to report errors during writes if RDB snapshotting fails \
    (stop-writes-on-bgsave-error option). Please check the Valkey logs for details about the RDB \
    error.\r\n";

const FUNCTIONS: u8 = 255;
const RETRY_SECONDS: i64 = 5;

const IDLE: u8 = 0;
const WRITING: u8 = 1;
const STOPPED: u8 = 2;
const RENAMING: u8 = 3;

static PHASE: AtomicU8 = AtomicU8::new(IDLE);
static STARTED_AT: AtomicI64 = AtomicI64::new(0);
static SAVED_AT: AtomicI64 = AtomicI64::new(0);
static SECONDS: AtomicI64 = AtomicI64::new(-1);
static IS_SAVED: AtomicBool = AtomicBool::new(true);
static WAS_EMPTIED: AtomicBool = AtomicBool::new(false);
static SAVED_CHANGES: AtomicU64 = AtomicU64::new(0);
static HELD_FOR: AtomicU64 = AtomicU64::new(0);
static SAVES: AtomicU64 = AtomicU64::new(0);
static LOADED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static COPIED: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
static NAME: Mutex<Option<String>> = Mutex::new(None);
static POINTS: Mutex<Points> = Mutex::new(Vec::new());

pub type Points = Vec<[i64; 2]>;

#[derive(Clone, Copy, PartialEq)]
pub enum After {
    Reply,
    GoOn,
    Exec,
}

pub struct Saving {
    after: After,
    changes: u64,
    pieces: Vec<Vec<u8>>,
}

impl Drop for Saving {
    fn drop(&mut self) {
        let _ = fs::remove_file(new_file());
        PHASE.store(IDLE, Release);
    }
}

impl Saving {
    pub fn start(after: After) -> Outcome<Saving> {
        change_phase(IDLE, WRITING).ok_or(RUNNING)?;
        STARTED_AT.store(now(), Relaxed);
        Ok(Saving {
            after,
            changes: 0,
            pieces: Vec::new(),
        })
    }

    pub fn start_instead() -> Option<Saving> {
        let starts = repeat_with(|| {
            change_phase(WRITING, STOPPED);
            sleep(LOCK_PAUSE);
            Saving::start(After::Reply).ok()
        });
        starts.flatten().next()
    }

    pub async fn run(self, replies: &mut Vec<u8>) {
        let is_answered = self.after == After::Exec;
        let reply = self.go().await;
        replies.extend(&reply[..reply.len() * usize::from(!is_answered)]);
    }

    async fn go(self) -> &'static [u8] {
        let after = self.after;
        let copying = spawn_blocking(move || self.copy());
        let Some(copied) = copying.await.ok().flatten() else {
            return scripts::busy_reply().as_bytes();
        };
        let writing = spawn_blocking(move || copied.finish());
        if after != After::Reply {
            return STARTED;
        }
        let is_saved = writing.await.is_ok_and(|is_saved| is_saved);
        [NOT_SAVED, "+OK\r\n"].map(str::as_bytes)[usize::from(is_saved)]
    }

    pub fn save(self) -> bool {
        self.copy().is_some_and(Saving::finish)
    }

    fn copy(mut self) -> Option<Saving> {
        let tries = repeat_with(hold_data);
        let mut waits = tries.take_while(|held| held.is_some() || !scripts::is_busy());
        let mut held = waits.find_map(|held| held)?;
        let held_at = Instant::now();
        self.changes = count_changes();
        self.pieces.push(copy_functions()?);
        for table in held.tables.values_mut() {
            table.is_uncopied = true;
        }
        let numbers: Vec<_> = held.tables.numbers().collect();
        drop(held);
        HELD_FOR.store(held_at.elapsed().as_micros() as u64, Relaxed);
        for number in &numbers {
            drop(find_table(*number)?.try_lock());
        }
        let mut counts = repeat_with(|| {
            sleep(LOCK_PAUSE);
            hold(&COPIED).len()
        });
        counts.find(|count| *count == numbers.len());
        self.pieces.append(&mut hold(&COPIED));
        Some(self)
    }

    fn save_held(mut self, held: &Locks) -> Option<()> {
        self.changes = count_changes();
        self.pieces.push(copy_functions()?);
        held.tables.values().for_each(copy_table);
        self.pieces.append(&mut hold(&COPIED));
        self.finish().then_some(())
    }

    fn finish(mut self) -> bool {
        let is_saved = self.write().is_ok();
        let is_stopped = PHASE.load(Relaxed) == STOPPED;
        let stays = self.after == After::Reply || is_stopped;
        let is_kept = is_saved || stays && IS_SAVED.load(Relaxed);
        IS_SAVED.store(is_kept, Relaxed);
        replicas::note_save(is_kept);
        SECONDS.store((now() - STARTED_AT.load(Relaxed)) / 1000, Relaxed);
        is_saved
    }

    fn write(&mut self) -> io::Result<()> {
        let mut file = BufWriter::new(File::create(new_file())?);
        file.write_all(VERSION)?;
        let mut sum = 0;
        for piece in mem::take(&mut self.pieces) {
            if !piece.is_empty() {
                (PHASE.load(Relaxed) == WRITING)
                    .then_some(())
                    .ok_or(ErrorKind::Interrupted)?;
                file.write_all(&(piece.len() as u64).to_le_bytes())?;
                file.write_all(&piece)?;
                sum = add_piece(sum, &piece);
            }
        }
        file.write_all(&0_u64.to_le_bytes())?;
        file.write_all(&sum.to_le_bytes())?;
        file.into_inner()?.sync_all()?;
        change_phase(WRITING, RENAMING).ok_or(ErrorKind::Interrupted)?;
        fs::rename(new_file(), show_file())?;
        File::open(".")?.sync_all()?;
        SAVED_AT.store(now() / 1000, Relaxed);
        SAVED_CHANGES.store(self.changes, Relaxed);
        SAVES.fetch_add(1, Relaxed);
        Ok(())
    }
}

pub fn name_file(name: &str) -> Option<()> {
    let is_plain = Path::new(name).file_name() == Some(name.as_ref());
    *hold(&NAME) = Some(is_plain.then(|| name.into())?);
    Some(())
}

pub fn show_file() -> String {
    hold(&NAME).clone().unwrap_or(FILE.into())
}

fn new_file() -> String {
    format!("{}.new", show_file())
}

fn hold_data() -> Option<Locks> {
    sleep(LOCK_PAUSE);
    let mut held = Locks::new(0);
    held.turn = Some(wait_for(&TURN, false)??);
    keys::lock_everything(database_count(), &mut held)?;
    Some(held)
}

fn copy_functions() -> Option<Vec<u8>> {
    let mut piece = vec![FUNCTIONS];
    write_bytes(&functions::dump()?, &mut piece);
    Some(piece)
}

pub fn copy_table(table: &Table) {
    let mut piece = Vec::new();
    for item in &table.rows.items {
        let value = values::to_bytes(item.value());
        piece.push((table.number / SHARDS) as u8);
        piece.extend(item.expiry().to_le_bytes());
        for bytes in [item.key(), &value] {
            write_bytes(bytes, &mut piece);
        }
    }
    hold(&COPIED).push(piece);
}

fn change_phase(from: u8, to: u8) -> Option<()> {
    let changed = PHASE.compare_exchange(from, to, Relaxed, Relaxed);
    changed.ok().map(|_| ())
}

fn count_changes() -> u64 {
    let used = CHANGES.iter().take(shard_count());
    used.map(|changes| changes.load(Relaxed)).sum()
}

fn unsaved_changes() -> u64 {
    count_changes().saturating_sub(SAVED_CHANGES.load(Relaxed))
}

fn add_piece(sum: u64, piece: &[u8]) -> u64 {
    let sums = [sum, piece.len() as u64, values::add_up(piece)];
    values::add_up(sums.map(u64::to_le_bytes).as_flattened())
}

pub fn save_behind(
    words: &[Key],
    saving: &mut Option<Box<Saving>>,
    in_multi: bool,
    replies: &mut Vec<u8>,
) -> Outcome<()> {
    let words: Vec<_> = words.iter().map(|word| word.to_ascii_uppercase()).collect();
    let words: Vec<_> = words.iter().map(Vec::as_slice).collect();
    match &*words {
        [] | [b"SCHEDULE"] => {
            if saving.is_none() {
                let after = [After::GoOn, After::Exec][usize::from(in_multi)];
                *saving = Some(Box::new(Saving::start(after)?));
            }
            replies.extend([b"", SCHEDULED][usize::from(in_multi)]);
        }
        [b"CANCEL"] if saving.take().is_some() => replies.extend(UNSCHEDULED),
        [b"CANCEL"] => {
            change_phase(WRITING, STOPPED).ok_or(NOT_RUNNING)?;
            replies.extend(CANCELLED);
        }
        [b"CANCEL", _] | [_, b"CANCEL"] => return Err(ONLY_CANCEL),
        _ => return Err(SYNTAX_ERROR),
    }
    Ok(())
}

pub fn read_points(words: &[impl AsRef<[u8]>]) -> Option<Points> {
    let words: Vec<_> = words.iter().map(AsRef::as_ref).collect();
    let words = match &*words {
        [] | [b""] => return Some(Vec::new()),
        [line] => line.split(|byte| *byte == b' ').collect(),
        _ => words,
    };
    let read = |word: &&[u8]| str::from_utf8(word).ok()?.parse().ok();
    let numbers: Vec<i64> = words.iter().map(read).collect::<Option<_>>()?;
    let (points, rest) = numbers.as_chunks();
    let counts = 0..=i64::from(i32::MAX);
    let is_right = |[seconds, count]: &[i64; 2]| *seconds > 0 && counts.contains(count);
    (rest.is_empty() && points.iter().all(is_right)).then(|| points.to_vec())
}

pub fn add_points(words: &[Vec<u8>]) -> Option<()> {
    let added = read_points(words)?;
    let mut points = hold(&POINTS);
    let kept = points.len() * usize::from(!added.is_empty());
    points.truncate(kept);
    points.extend(added);
    Some(())
}

pub fn set_points(points: Points) {
    *hold(&POINTS) = points;
}

pub fn has_points() -> bool {
    !hold(&POINTS).is_empty()
}

pub fn show_points() -> String {
    let points = hold(&POINTS);
    let numbers: Vec<_> = points.as_flattened().iter().map(i64::to_string).collect();
    numbers.join(" ")
}

fn is_due() -> bool {
    let second = now() / 1000;
    let passed = second - last_time();
    let is_reached =
        |[seconds, count]: &[i64; 2]| passed > *seconds && unsaved_changes() >= *count as u64;
    let rested = second - STARTED_AT.load(Relaxed) / 1000 > RETRY_SECONDS;
    let is_reached = hold(&POINTS).iter().any(is_reached);
    let is_wanted = is_reached && (rested || IS_SAVED.load(Relaxed));
    (is_wanted || WAS_EMPTIED.load(Relaxed)) && !scripts::is_busy()
}

pub fn save_when_due() {
    if is_due()
        && let Ok(saving) = Saving::start(After::GoOn)
    {
        WAS_EMPTIED.store(false, Relaxed);
        let _ = Builder::new().spawn(|| saving.save());
    }
}

pub fn save_emptied(held: &mut Locks) {
    if has_points() {
        change_phase(WRITING, STOPPED);
        let locked = keys::lock_everything(database_count(), held);
        let started = locked.and_then(|_| Saving::start(After::Reply).ok());
        WAS_EMPTIED.store(started.is_none(), Relaxed);
        started.and_then(|saving| saving.save_held(held));
    }
}

pub fn find_refusal() -> Option<&'static str> {
    let is_refused = !IS_SAVED.load(Relaxed) && STOPS_WRITES.is_on() && has_points();
    is_refused.then_some(NOT_KEPT)
}

pub fn last_time() -> i64 {
    SAVED_AT.load(Relaxed)
}

pub fn forget_count() {
    SAVES.store(0, Relaxed);
}

pub fn last_hold() -> u64 {
    HELD_FOR.load(Relaxed)
}

pub fn describe() -> String {
    let is_running = PHASE.load(Acquire) != IDLE;
    let seconds = (now() - STARTED_AT.load(Relaxed)) / 1000;
    let [loaded, expired] = LOADED.each_ref().map(|count| count.load(Relaxed));
    let changes = unsaved_changes();
    let mut lines = vec!["# Persistence".into()];
    lines.extend(replicas::describe_loading());
    lines.extend([
        format!("rdb_changes_since_last_save:{changes}"),
        format!("rdb_bgsave_in_progress:{}", i32::from(is_running)),
        format!("rdb_last_save_time:{}", last_time()),
        format!(
            "rdb_last_bgsave_status:{}",
            ["err", "ok"][usize::from(IS_SAVED.load(Relaxed))]
        ),
        format!("rdb_last_bgsave_time_sec:{}", SECONDS.load(Relaxed)),
        format!(
            "rdb_current_bgsave_time_sec:{}",
            [-1, seconds][usize::from(is_running)]
        ),
        format!("rdb_saves:{}", SAVES.load(Relaxed)),
        format!("rdb_last_load_keys_expired:{expired}"),
        format!("rdb_last_load_keys_loaded:{loaded}"),
        "aof_enabled:0".into(),
        "aof_rewrite_in_progress:0".into(),
        "aof_rewrite_scheduled:0".into(),
        "aof_last_rewrite_time_sec:-1".into(),
        "aof_current_rewrite_time_sec:-1".into(),
        "aof_last_bgrewrite_status:ok".into(),
        "aof_last_write_status:ok\r\n".into(),
    ]);
    lines.join("\r\n")
}

pub fn load() -> Result<()> {
    SAVED_AT.store(now() / 1000, Relaxed);
    match load_file(b"REPLACE", &mut Locks::new(0)) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) if error.kind() == ErrorKind::InvalidData => {
            Err(format!("{} {DAMAGED}", show_file()).into())
        }
        loaded => Ok(loaded?),
    }
}

fn load_file(policy: &[u8], held: &mut Locks) -> io::Result<()> {
    let file = File::open(show_file())?;
    let length = file.metadata()?.len();
    if policy == b"FLUSH" {
        keys::empty_all(held);
    }
    LOADED.iter().for_each(|count| count.store(0, Relaxed));
    let loaded = read(BufReader::new(file), length, policy, held);
    SAVED_CHANGES.store(count_changes(), Relaxed);
    Ok(loaded.ok_or(ErrorKind::InvalidData)?)
}

pub fn reload(words: &[Key], held: &mut Locks) -> Outcome<()> {
    let has = |name: &&[u8]| words.iter().any(|word| word.eq_ignore_ascii_case(name));
    let names: [&[u8]; 3] = [b"NOSAVE", b"NOFLUSH", b"MERGE"];
    let is_known = |word: &Key| names.contains(&&*word.to_ascii_uppercase());
    words.iter().all(is_known).then_some(()).ok_or(BAD_RELOAD)?;
    let [loads_only, keeps, merges] = names.each_ref().map(has);
    keys::lock_everything(database_count(), held).ok_or("")?;
    if !loads_only {
        Saving::start(After::Reply)?
            .save_held(held)
            .ok_or(NOT_SAVED)?;
    }
    let policies: [&[u8]; 3] = [b"FLUSH", b"APPEND", b"REPLACE"];
    let policy = policies[usize::from(keeps) + usize::from(keeps && merges)];
    load_file(policy, held).map_err(|_| NOT_LOADED)
}

pub fn note_loaded(count: isize) {
    let [loaded, expired] = &LOADED;
    loaded.store(count as u64, Relaxed);
    expired.store(0, Relaxed);
}

fn read_number(input: &mut impl Read) -> Option<u64> {
    let mut number = [0; 8];
    input.read_exact(&mut number).ok()?;
    Some(u64::from_le_bytes(number))
}

fn read(mut input: impl Read, length: u64, policy: &[u8], held: &mut Locks) -> Option<()> {
    (read_number(&mut input)? == u64::from_le_bytes(*VERSION)).then_some(())?;
    let mut sum = 0;
    loop {
        let size = read_number(&mut input)?;
        if size == 0 {
            break;
        }
        (size <= length).then_some(())?;
        let mut piece = vec![0; usize::try_from(size).ok()?];
        input.read_exact(&mut piece).ok()?;
        sum = add_piece(sum, &piece);
        let mut rest = &*piece;
        while !rest.is_empty() {
            load_key(&mut rest, policy, held)?;
        }
    }
    let is_whole = read_number(&mut input)? == sum && input.read(&mut [0]).ok()? == 0;
    is_whole.then_some(())
}

fn load_key(rest: &mut &[u8], policy: &[u8], held: &mut Locks) -> Option<()> {
    let (database, after) = rest.split_first()?;
    if *database == FUNCTIONS {
        *rest = after;
        return functions::restore(read_bytes(rest)?, Some(&policy.into()), false).ok();
    }
    let delay = SETTINGS[LOAD_DELAY].get().max(0);
    sleep(Duration::from_micros(delay as u64));
    let (expiry, after) = after.split_first_chunk()?;
    *rest = after;
    let database = usize::from(*database);
    (database < database_count()).then_some(())?;
    let expiry = i64::from_le_bytes(*expiry);
    let key = read_bytes(rest)?;
    let value = values::from_bytes(read_bytes(rest)?)?;
    let hash = hash_key(key);
    [create, open][usize::from(held.tables.is_empty())](database);
    let mut table = lock_table(database * SHARDS + find_shard(hash), held)?;
    (policy != b"APPEND" || table.get(hash, key).is_none()).then_some(())?;
    if !value.view().has_ended() {
        LOADED[usize::from(removes_at_once(expiry, now))].fetch_add(1, Relaxed);
        table.insert_unless_past(hash, key.into(), value, expiry);
    }
    Some(())
}

fn write_bytes(bytes: &[u8], piece: &mut Vec<u8>) {
    piece.extend((bytes.len() as u64).to_le_bytes());
    piece.extend(bytes);
}

fn read_bytes<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let length = usize::try_from(read_number(rest)?).ok()?;
    let (bytes, after) = rest.split_at_checked(length)?;
    *rest = after;
    Some(bytes)
}
