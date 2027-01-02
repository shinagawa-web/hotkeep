use std::fs::File;
use std::ops::Deref;
use std::os::unix::fs::FileExt;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex};
use std::task::{Context, Poll};
use std::time::Instant;
use std::{array, io};

use tikv_jemalloc_ctl::{epoch, stats};
use tokio::io::{AsyncRead, ReadBuf};
use tokio::net::tcp::ReadHalf;

use crate::measures::{self, hold};
use crate::slots::SLOTS;
use crate::{
    DATABASES, Key, Locks, NEVER, calls, commands, hash_key, lock_shard, now, room, saving,
    slot_stats,
};

pub const HITS: usize = 0;
pub const MISSES: usize = 1;
pub const EVICTED: usize = 2;
pub const EXPIRED: usize = 3;
pub const COMMANDS: usize = 4;
pub const CONNECTIONS: usize = 5;
pub const REJECTED: usize = 6;
pub const ERRORS: usize = 7;
pub const RECEIVED: usize = 8;
pub const SENT: usize = 9;
pub const EXPIRED_FIELDS: usize = 10;
pub const FREED_LARGE: usize = 11;
pub const REJECTED_PREFERRED: usize = 12;
pub const TOO_LONG: usize = 13;
pub const EVICTED_CLIENTS: usize = 14;
pub const READS: usize = 15;
pub const WRITES: usize = 16;
pub const WHOLE_SYNCS: usize = 17;
pub const SHORT_SYNCS: usize = 18;
pub const REFUSED_SYNCS: usize = 19;
pub const TOO_SLOW: usize = 20;
pub const FROM_PRIMARY: usize = 21;
pub const TO_REPLICAS: usize = 22;
pub const UNEXPECTED: usize = 23;
pub const CHECKED_PARTS: usize = 24;
const TOTALS: usize = 25;

pub const KEYS: usize = 0;
const ENDING: usize = 1;
const ENDS: usize = 2;
pub const WITH_ENDING_FIELDS: usize = 3;
const OF_DATABASE: usize = 4;

pub const OF_COMMAND: usize = 4;
const COMMAND_NAMES: usize = 512;

const COMMANDS_START: usize = TOTALS + DATABASES * OF_DATABASE;
const IN_HAND: usize = COMMANDS_START + COMMAND_NAMES * OF_COMMAND;
const PLACES: usize = IN_HAND + 1;
const MOVING: [usize; 4] = [CONNECTIONS, RECEIVED, SENT, IN_HAND];
const RATED: [usize; 5] = [COMMANDS, RECEIVED, SENT, FROM_PRIMARY, TO_REPLICAS];
const RATE_SAMPLES: usize = 16;
const ENDS_START: i64 = 1_767_225_600_000;
const FARTHEST: i64 = 1 << 40;
const STATUS_LENGTH: usize = 128;
const PAGE: usize = 4096;
const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];

#[repr(align(128))]
struct Counts([AtomicU64; PLACES]);

struct Rate {
    time: Option<Instant>,
    counts: [u64; RATED.len()],
    samples: [[u64; RATED.len()]; RATE_SAMPLES],
    next: usize,
}

pub struct Input<'a> {
    half: ReadHalf<'a>,
    in_hand: u64,
    is_from_primary: bool,
}

pub struct Memory {
    pub used: usize,
    pub resident: usize,
    pub peak: usize,
}

static ALL: Mutex<Vec<&'static Counts>> = Mutex::new(Vec::new());
static BEFORE: Mutex<[u64; PLACES]> = Mutex::new([0; PLACES]);
static RATE: Mutex<Rate> = Mutex::new(Rate {
    time: None,
    counts: [0; RATED.len()],
    samples: [[0; RATED.len()]; RATE_SAMPLES],
    next: 0,
});
static PEAK: AtomicUsize = AtomicUsize::new(0);
static STATUS: LazyLock<Option<File>> = LazyLock::new(|| File::open("/proc/self/statm").ok());
pub static STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);

thread_local! {
    static OWN: &'static Counts = register();
}

impl<'a> Input<'a> {
    pub fn new(half: ReadHalf<'a>) -> Self {
        Input {
            half,
            in_hand: 0,
            is_from_primary: false,
        }
    }

    pub fn count_from_primary(&mut self, waiting: usize) {
        self.is_from_primary = true;
        add(FROM_PRIMARY, waiting as u64);
    }

    fn note_in_hand(&mut self, in_hand: u64) {
        add(IN_HAND, in_hand.wrapping_sub(self.in_hand));
        self.in_hand = in_hand;
    }
}

impl Drop for Input<'_> {
    fn drop(&mut self) {
        self.note_in_hand(0);
    }
}

impl<'a> Deref for Input<'a> {
    type Target = ReadHalf<'a>;

    fn deref(&self) -> &ReadHalf<'a> {
        &self.half
    }
}

impl AsyncRead for Input<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context,
        buffer: &mut ReadBuf,
    ) -> Poll<io::Result<()>> {
        let before = buffer.filled().len();
        let read = Pin::new(&mut self.half).poll_read(context, buffer);
        let received = buffer.filled().len() - before;
        add(RECEIVED, received as u64);
        add(READS, u64::from(received > 0));
        if self.is_from_primary {
            add(FROM_PRIMARY, received as u64);
        }
        self.note_in_hand(u64::from(received > 0));
        read
    }
}

fn register() -> &'static Counts {
    let own = Box::leak(Box::new(Counts([const { AtomicU64::new(0) }; PLACES])));
    hold(&ALL).push(own);
    own
}

#[inline(always)]
pub fn add(place: usize, added: u64) {
    OWN.with(|own| {
        let count = &own.0[place];
        count.store(count.load(Relaxed).wrapping_add(added), Relaxed);
    });
}

pub fn own_misses() -> u64 {
    OWN.with(|own| own.0[MISSES].load(Relaxed))
}

#[inline(always)]
pub fn found<T>(item: Option<T>) -> Option<T> {
    add([HITS, MISSES][usize::from(item.is_none())], 1);
    item
}

fn sums<const COUNT: usize>(start: usize) -> [u64; COUNT] {
    let mut sums = [0_u64; COUNT];
    for counts in hold(&ALL).iter() {
        for (sum, count) in sums.iter_mut().zip(&counts.0[start..]) {
            *sum = sum.wrapping_add(count.load(Relaxed));
        }
    }
    sums
}

fn sum(place: usize) -> u64 {
    let [sum] = sums(place);
    sum
}

fn sums_since_reset<const COUNT: usize>(start: usize) -> [u64; COUNT] {
    let before = hold(&BEFORE);
    let sums = sums::<COUNT>(start);
    array::from_fn(|place| sums[place].wrapping_sub(before[start + place]))
}

fn place(database: usize, count: usize) -> usize {
    TOTALS + database * OF_DATABASE + count
}

pub fn add_to(database: usize, count: usize, added: i64) {
    add(place(database, count), added as u64);
}

fn change(database: usize, count: usize, before: i64, after: i64) {
    let added = i64::from(after != NEVER) - i64::from(before != NEVER);
    add_to(database, count, added);
}

fn distance(end: i64) -> i64 {
    let distance = end.saturating_sub(ENDS_START);
    distance.clamp(-FARTHEST, FARTHEST) * i64::from(end != NEVER)
}

pub fn change_end(database: usize, before: i64, after: i64) {
    if before != after {
        change(database, ENDING, before, after);
        add_to(database, ENDS, distance(after) - distance(before));
    }
}

pub fn change_field_end(database: usize, before: i64, after: i64) {
    if before != after {
        change(database, WITH_ENDING_FIELDS, before, after);
    }
}

fn of_database(database: usize) -> [i64; OF_DATABASE] {
    sums(place(database, 0)).map(|sum| sum as i64)
}

/// The keys of a database, and those of them that end.
pub fn count_keys(database: usize) -> [usize; 2] {
    let [keys, ending, ..] = of_database(database);
    [keys, ending].map(|count| count.max(0) as usize)
}

pub fn has_ends(database: usize) -> bool {
    [ENDING, WITH_ENDING_FIELDS]
        .iter()
        .any(|count| sum(place(database, *count)) != 0)
}

fn set_database(database: usize, before: [i64; OF_DATABASE], after: [i64; OF_DATABASE]) {
    for (count, (before, after)) in before.into_iter().zip(after).enumerate() {
        add_to(database, count, after.wrapping_sub(before));
    }
}

pub fn swap_databases(first: usize, second: usize) {
    let (one, other) = (of_database(first), of_database(second));
    set_database(first, one, other);
    set_database(second, other, one);
}

fn lookups(name: &[u8]) -> usize {
    match name {
        b"XREAD" | b"XREADGROUP" => 2,
        b"HGETEX" | b"PHGET" | b"PHGETALL" | b"PHMGET" | b"PHPATHCOUNT" | b"PHPATHEXISTS"
        | b"PHPATHSCAN" | b"PHPREFIXES" | b"PHSCAN" | b"XACK" | b"XAUTOCLAIM" | b"XCLAIM"
        | b"XINFO" | b"XLEN" | b"XPENDING" | b"XRANGE" | b"XREVRANGE" => 1,
        _ => 0,
    }
}

pub fn note_lookups(name: &[u8], request: &[Key], held: &mut Locks) -> Option<()> {
    for _ in 0..lookups(name) {
        let keys = commands::find_valid_keys(name, request);
        for key in keys.into_iter().flatten() {
            found(lock_shard(hash_key(key), held)?.look_at(key));
        }
    }
    Some(())
}

pub fn totals() -> [u64; TOTALS] {
    sums_since_reset(0)
}

#[inline(always)]
pub fn add_to_command(command: usize, kind: usize, added: u64) {
    add(COMMANDS_START + command * OF_COMMAND + kind, added);
}

pub fn of_command(command: usize) -> [u64; OF_COMMAND] {
    sums_since_reset(COMMANDS_START + command * OF_COMMAND)
}

pub fn reset() {
    calls::forget_errors();
    measures::forget_times();
    slot_stats::forget(0..SLOTS);
    *hold(&BEFORE) = sums(0);
    saving::forget_count();
    hold(&RATE).samples = [[0; RATED.len()]; RATE_SAMPLES];
}

pub fn sample_rate() {
    let counts = RATED.map(sum);
    let mut rate = hold(&RATE);
    let now = Instant::now();
    let passed = now - rate.time.replace(now).unwrap_or(now);
    let place = rate.next % RATE_SAMPLES;
    let passed = (passed.as_millis() as u64).max(1);
    rate.samples[place] = array::from_fn(|kind| (counts[kind] - rate.counts[kind]) * 1000 / passed);
    rate.next += 1;
    rate.counts = counts;
}

pub fn rates() -> [u64; RATED.len()] {
    let samples = hold(&RATE).samples;
    array::from_fn(|kind| {
        let sum: u64 = samples.iter().map(|sample| sample[kind]).sum();
        sum / RATE_SAMPLES as u64
    })
}

pub fn note_peak(seen: &mut Option<[u64; MOVING.len()]>) {
    let moved = Some(MOVING.map(sum));
    let is_working = sum(IN_HAND) != 0;
    if is_working || *seen != moved {
        measure_memory();
        *seen = moved;
    }
}

pub fn measure_memory() -> Option<Memory> {
    epoch::advance().ok()?;
    let used = stats::allocated::read().ok()?;
    let mapped = stats::resident::read().ok()?;
    let mut status = [0; STATUS_LENGTH];
    let read = STATUS
        .as_ref()
        .and_then(|file| file.read_at(&mut status, 0).ok());
    let status = String::from_utf8_lossy(&status[..read.unwrap_or_default()]);
    let pages = status.split(' ').nth(1).and_then(|word| word.parse().ok());
    Some(Memory {
        used,
        resident: pages.map_or(mapped, |pages: usize| pages * PAGE),
        peak: PEAK.fetch_max(used, Relaxed).max(used),
    })
}

pub fn shorten_size(size: usize) -> String {
    let unit = (size.max(1).ilog2() / 10).min(UNITS.len() as u32 - 1);
    let decimals = 2 * usize::from(unit > 0);
    let number = size as f64 / (1_u64 << (10 * unit)) as f64;
    format!("{number:.decimals$}{}", UNITS[unit as usize])
}

// DBSIZE gives the number that is kept with the room. It changes when the keys are unlocked, so
// in a transaction or a script it is behind.
pub fn describe_database(database: usize, is_free: bool) -> Option<String> {
    let [keys, ending, ends, fields] = of_database(database);
    let keys = [keys, room::keys(database) as i64][usize::from(is_free)];
    let left = ENDS_START.wrapping_add(ends / ending.max(1)) - now();
    let left = left.max(0) * i64::from(ending > 0);
    let shown = format!("db{database}:keys={keys},expires={ending},avg_ttl={left}");
    (keys > 0).then_some(format!("{shown},keys_with_volatile_items={fields}\r\n"))
}
