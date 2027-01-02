use std::collections::{BTreeMap, BTreeSet};
use std::future::poll_fn;
use std::io::Write;
use std::mem;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::sleep;

use crate::cluster::{self, map};
use crate::cluster_state::{Cluster, Id};
use crate::measures::{MOVES_KEPT, SETTINGS, hold};
use crate::migrate::{self, Target, until_free};
use crate::slots::{SLOTS, find_slot};
use crate::{
    Key, Locks, NOT_A_NUMBER, Outcome, PIECE, POLICY, SHARDS, SYNTAX_ERROR, Value, bulk, bulks,
    can_remove, change_texts, hash_key, keys, lock_shard, now, shorten, values, write_integer,
};

const ONLY_PRIMARIES: &str = "-ERR Slot migration can only be used on primary nodes.\r\n";
const BY_HAND: [&str; 2] = [
    "-ERR Slots are being manually migrated\r\n",
    "-ERR Slots are being manually imported\r\n",
];
const NO_RANGES: &str = "-ERR No slot ranges specified\r\n";
const NO_LAST_SLOT: &str = "-ERR No end slot for final slot range\r\n";
const TWO_SHARDS: &str = "-ERR Requested slots span multiple shards\r\n";
const NOT_MINE: &str = "-ERR Slots are not served by this node.\r\n";
const TWO_MOVES: &str = "-ERR Slot ranges in migrations overlap\r\n";
const TO_MYSELF: &str = "-ERR Target node can not be this node.\r\n";
const ID_LENGTH: usize = 40;

const NOT_READY: &str = "-ERR The slots cannot move to this server\r\n";
const ENDED: &str = "-ERR This move has ended\r\n";
const STILL_TAKING: &str = "-TRYAGAIN The slots are being taken\r\n";
const OK: &str = "+OK\r\n";
const EMPTIED: &str = "The data was removed during the move";
const NO_MOVES: &str = "-ERR No migrations ongoing\r\n";
const NO_ROOM: &str = "Ran out of memory (OOM) during slot import";
const GIVEN_UP: &str = "The source ended the move";
const LOST: &str = "The slots belong to another server now";
const SILENT: &str = "No message of the source came in time";
const REFUSED: &str = "The target did not take the slots";
const COPYING: &str = "replicating";
const TAKING: &str = "taking";
const SUCCESS: &str = "success";
const FAILED: &str = "failed";
const CANCELLED: &str = "cancelled";
const MOST_ROUNDS: usize = 100;
const FEW_KEYS: usize = 100;
const ASK_PAUSE: Duration = Duration::from_millis(100);

static MOVES: Mutex<Vec<Move>> = Mutex::new(Vec::new());
static MOVING: [AtomicBool; SLOTS] = [const { AtomicBool::new(false) }; SLOTS];
static CHANGES: Mutex<Changes> = Mutex::new(Changes {
    keys: BTreeSet::new(),
    emptied: BTreeSet::new(),
});

type Range = (usize, usize);
type Ranges = Vec<Range>;
pub type Staged = BTreeMap<Key, (Value, i64, usize)>;

struct Changes {
    keys: BTreeSet<(usize, Key)>,
    emptied: BTreeSet<usize>,
}

struct Move {
    name: String,
    is_export: bool,
    ranges: Ranges,
    source: Id,
    target: Id,
    created: i64,
    updated: i64,
    state: &'static str,
    answer: &'static str,
    message: String,
    staged: Staged,
    stop: Arc<Notify>,
}

struct Export {
    name: String,
    ranges: Ranges,
    source: Id,
    target: Id,
}

impl Move {
    fn new(export: &Export, is_export: bool) -> Move {
        Move {
            name: export.name.clone(),
            is_export,
            ranges: export.ranges.clone(),
            source: export.source,
            target: export.target,
            created: now(),
            updated: now(),
            state: COPYING,
            answer: ENDED,
            message: String::new(),
            staged: Staged::new(),
            stop: Arc::default(),
        }
    }

    fn is_going_on(&self) -> bool {
        [COPYING, TAKING].contains(&self.state)
    }

    fn change(&mut self, state: &'static str, answer: &'static str) {
        (self.state, self.answer, self.updated) = (state, answer, now());
    }

    fn fail(&mut self, message: String) {
        self.change(FAILED, ENDED);
        self.message = message;
        self.take_staged();
    }

    fn take_staged(&mut self) -> Staged {
        let size = self.staged.values().map(|(_, _, size)| size).sum();
        let _ = change_texts(size, 0, false);
        mem::take(&mut self.staged)
    }

    fn stage(&mut self, key: &Key, value: Option<(Value, i64)>, size: usize) -> Outcome<()> {
        let before = self.staged.remove(key).map_or(0, |(_, _, size)| size);
        let size = size * usize::from(value.is_some());
        let is_limited = !can_remove(POLICY.load(Relaxed));
        let counted = change_texts(before, size, is_limited);
        if counted.is_err() {
            let _ = change_texts(before, 0, false);
            self.fail(NO_ROOM.into());
        }
        counted?;
        let value = value.map(|(value, expiry)| (key.clone(), (value, expiry, size)));
        self.staged.extend(value);
        Ok(())
    }

    fn show(&self, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
        let ranges = self.ranges.iter();
        let ranges: Vec<_> = ranges
            .map(|(first, last)| format!("{first}-{last}"))
            .collect();
        let texts = [
            ("name", self.name.clone()),
            (
                "operation",
                ["IMPORT", "EXPORT"][usize::from(self.is_export)].into(),
            ),
            ("slot_ranges", ranges.join(" ")),
            ("target_node", self.target.to_string()),
            ("source_node", self.source.to_string()),
        ];
        replies.extend(map(protocol, 12).into_bytes());
        write_texts(&texts, replies)?;
        let updated = self.updated / 1000;
        let times = [
            ("create_time", self.created / 1000),
            ("last_update_time", updated),
            ("last_ack_time", updated),
        ];
        write_numbers(&times, replies)?;
        let state = ("state", self.state.to_string());
        write_texts(&[state, ("message", self.message.clone())], replies)?;
        write_numbers(&[("cow_size", 0), ("remaining_repl_size", 0)], replies)
    }
}

fn write_texts(texts: &[(&str, String)], replies: &mut Vec<u8>) -> Option<()> {
    let mut texts = texts.iter().flat_map(|(name, text)| [*name, text]);
    texts.try_for_each(|text| bulk(text.as_bytes(), replies))
}

fn write_numbers(numbers: &[(&str, i64)], replies: &mut Vec<u8>) -> Option<()> {
    for (name, number) in numbers {
        bulk(name.as_bytes(), replies)?;
        write_integer(b':', *number, replies);
    }
    Some(())
}

pub fn show(protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let mut moves = hold(&MOVES);
    forget_old(&mut moves);
    write!(replies, "*{}\r\n", moves.len()).ok()?;
    let mut moves = moves.iter().rev();
    moves.try_for_each(|known| known.show(protocol, replies))
}

#[inline(always)]
pub fn note_change(number: usize, key: &[u8]) {
    let slot = number % SHARDS;
    if MOVING[slot].load(Relaxed) {
        hold(&CHANGES).keys.insert((slot, key.into()));
    }
}

pub fn note_emptied(number: usize) {
    let slot = number % SHARDS;
    if MOVING[slot].load(Relaxed) {
        hold(&CHANGES).emptied.insert(slot);
    }
}

fn list_slots(ranges: &Ranges) -> Vec<usize> {
    let ranges = ranges.iter();
    ranges.flat_map(|(first, last)| *first..=*last).collect()
}

fn find_ranges(words: &[Key]) -> Result<Ranges, String> {
    let (pairs, rest) = words.as_chunks::<2>();
    let is_whole = rest.is_empty() && !pairs.is_empty();
    is_whole.then_some(()).ok_or(SYNTAX_ERROR)?;
    pairs.iter().map(|pair| read_range(pair)).collect()
}

fn read_move(rest: &mut &[Key]) -> Result<Export, String> {
    let mut words = rest.iter();
    let place = words.position(|word| word.eq_ignore_ascii_case(b"NODE"));
    let (ranges, after) = rest.split_at(place.ok_or(SYNTAX_ERROR)?);
    let target = after.get(1).ok_or(SYNTAX_ERROR)?;
    *rest = &after[2..];
    Ok(Export {
        name: cluster::new_id().to_string(),
        ranges: find_ranges(&ranges[1..])?,
        source: cluster::my_id(),
        target: cluster::find_known(target).ok_or(NOT_READY)?,
    })
}

fn read_moves(mut words: &[Key], moves: &[Move]) -> Result<Vec<Export>, String> {
    cluster::check_moves(words)?;
    let going_on = moves.iter().filter(|known| known.is_going_on());
    let mut taken: BTreeSet<_> = going_on
        .flat_map(|known| list_slots(&known.ranges))
        .collect();
    let mut exports = Vec::new();
    while !words.is_empty() {
        let export = read_move(&mut words)?;
        for slot in list_slots(&export.ranges) {
            let error = format!("-ERR I am already migrating slot {slot}.\r\n");
            taken.insert(slot).then_some(()).ok_or(error)?;
        }
        exports.push(export);
    }
    Ok(exports)
}

fn note_move(moves: &mut Vec<Move>, known: Move) {
    moves.push(known);
    forget_old(moves);
}

fn forget_old(moves: &mut Vec<Move>) {
    let ended = moves.iter().filter(|known| !known.is_going_on()).count();
    let mut extra = ended.saturating_sub(SETTINGS[MOVES_KEPT].get() as usize);
    moves.retain(|known| {
        let is_old = extra > 0 && !known.is_going_on();
        extra -= usize::from(is_old);
        !is_old
    });
}

pub fn is_moving(slot: usize) -> bool {
    MOVING[slot].load(Relaxed)
}

pub fn cancel() -> &'static str {
    let mut moves = hold(&MOVES);
    let moves = moves.iter_mut();
    let running = moves.filter(|known| known.is_export && known.state == COPYING);
    let cancelled = running.map(|known| {
        known.change(CANCELLED, ENDED);
        known.stop.notify_one();
        let slots = list_slots(&known.ranges);
        set_moving(&slots, false);
        forget_changes(&slots);
    });
    [NO_MOVES, OK][usize::from(cancelled.count() > 0)]
}

pub fn start(words: &[Key], replies: &mut Vec<u8>) {
    let mut moves = hold(&MOVES);
    let exports = read_moves(words, &moves);
    let reply = exports.map(|exports| {
        for export in exports {
            let known = Move::new(&export, true);
            let stop = known.stop.clone();
            note_move(&mut moves, known);
            set_moving(&list_slots(&export.ranges), true);
            cluster::run_beside(move_slots(export, stop));
        }
        OK.to_string()
    });
    replies.extend(reply.unwrap_or_else(|error| error).into_bytes());
}

async fn until_stopped(
    work: impl Future<Output = Result<(), String>>,
    stop: &Notify,
) -> Result<(), String> {
    let (mut work, mut stopped) = (pin!(work), pin!(stop.notified()));
    let step = poll_fn(|context| {
        let is_stopped = stopped.as_mut().poll(context).is_ready();
        let stopped = is_stopped.then(|| Poll::Ready(Err(CANCELLED.into())));
        stopped.unwrap_or_else(|| work.as_mut().poll(context))
    });
    step.await
}

async fn move_slots(export: Export, stop: Arc<Notify>) {
    let slots = list_slots(&export.ranges);
    let result = until_stopped(copy_and_give(&export, &slots), &stop).await;
    let is_given = result.is_ok();
    if start_to_give(&export.name).is_some() {
        until_free(|| cluster::end_hold(&slots, is_given.then_some(export.target))).await;
        note_end(&export, &slots, result);
    }
    if !is_given {
        end_at_target(&export).await;
    }
}

fn note_end(export: &Export, slots: &[usize], result: Result<(), String>) {
    let mut moves = hold(&MOVES);
    set_moving(slots, false);
    forget_changes(slots);
    let known = find_export(&mut moves, &export.name);
    known.into_iter().for_each(|known| match &result {
        Ok(()) => known.change(SUCCESS, OK),
        Err(message) => known.fail(message.trim_end().into()),
    });
}

fn find_export<'a>(moves: &'a mut [Move], name: &str) -> Option<&'a mut Move> {
    let mut moves = moves.iter_mut().filter(|known| known.is_export);
    moves.find(|known| known.name == name)
}

fn start_to_give(name: &str) -> Option<()> {
    let mut moves = hold(&MOVES);
    let known = find_export(&mut moves, name).filter(|known| known.is_going_on())?;
    known.change(TAKING, ENDED);
    Some(())
}

fn write_end(name: &str) -> Vec<u8> {
    let words = ["CLUSTER", "SYNCSLOTS", "HOTKEEP.END", name];
    let mut request = Vec::new();
    bulks('*', words.len(), words.iter(), &mut request);
    request
}

async fn end_at_target(export: &Export) {
    if let Ok(mut target) = open(export).await {
        target.ask_once(&write_end(&export.name)).await;
    }
}

fn set_moving(slots: &[usize], is_moving: bool) {
    for slot in slots {
        MOVING[*slot].store(is_moving, Relaxed);
    }
}

impl Changes {
    fn take_keys(&mut self, slots: &BTreeSet<usize>) -> Vec<Key> {
        let changed = self.keys.extract_if(.., |(slot, _)| slots.contains(slot));
        changed.map(|(_, key)| key).collect()
    }
}

fn forget_changes(slots: &[usize]) {
    let slots: BTreeSet<_> = slots.iter().copied().collect();
    let mut changes = hold(&CHANGES);
    changes.take_keys(&slots);
    changes.emptied = &changes.emptied - &slots;
}

fn take_changes(name: &str, slots: &[usize]) -> Result<Vec<Key>, String> {
    let mut moves = hold(&MOVES);
    let known = find_export(&mut moves, name).filter(|known| known.is_going_on());
    known.ok_or(CANCELLED)?;
    let slots: BTreeSet<_> = slots.iter().copied().collect();
    let mut changes = hold(&CHANGES);
    let is_kept = changes.emptied.is_disjoint(&slots);
    is_kept.then_some(()).ok_or(EMPTIED)?;
    Ok(changes.take_keys(&slots))
}

async fn open(export: &Export) -> Result<Target, String> {
    let address = cluster::find_address(export.target).ok_or(LOST)?;
    Target::open(&address, cluster::silence()).await
}

fn write_ranges(step: &str, export: &Export) -> Vec<u8> {
    let ranges = export.ranges.iter();
    let ranges = ranges.flat_map(|(first, last)| [first.to_string(), last.to_string()]);
    let words = ["CLUSTER", "SYNCSLOTS", step, &export.name].map(String::from);
    let words = words.into_iter().chain([export.source.to_string()]);
    let words: Vec<_> = words.chain(ranges).collect();
    let mut request = Vec::new();
    bulks('*', words.len(), words.iter(), &mut request);
    request
}

async fn copy_and_give(export: &Export, slots: &[usize]) -> Result<(), String> {
    let mut target = open(export).await?;
    target
        .ask(&write_ranges("HOTKEEP.START", export), 1)
        .await?;
    for slot in slots {
        send_keys(
            &mut target,
            &export.name,
            until_free(|| list_keys(*slot)).await,
        )
        .await?;
    }
    for _ in 0..MOST_ROUNDS {
        let changed = take_changes(&export.name, slots)?;
        let is_last = changed.len() <= FEW_KEYS;
        send_keys(&mut target, &export.name, changed).await?;
        if is_last {
            break;
        }
    }
    start_to_give(&export.name).ok_or(CANCELLED)?;
    let is_held = until_free(|| cluster::hold_slots(slots)).await;
    is_held.then_some(()).ok_or(LOST)?;
    send_keys(
        &mut target,
        &export.name,
        take_changes(&export.name, slots)?,
    )
    .await?;
    let is_taken = ask_until_known(export, slots).await;
    is_taken.then_some(()).ok_or(REFUSED.into())
}

async fn ask_until_known(export: &Export, slots: &[usize]) -> bool {
    let (mut known, mut pause) = (None, Duration::ZERO);
    while known.is_none() {
        sleep(pause).await;
        pause = ASK_PAUSE;
        let is_lost = !cluster::owns(slots, export.source);
        known = ask_to_take(export).await.or(is_lost.then_some(true));
        cluster::hold_others(known.is_some());
    }
    known == Some(true)
}

async fn ask_to_take(export: &Export) -> Option<bool> {
    let mut target = open(export).await.ok()?;
    let request = write_ranges("HOTKEEP.TAKE", export);
    let error = target.ask_once(&request).await?.err();
    let has_ended = |error: Vec<u8>| migrate::is_error(&error, ENDED).then_some(false);
    error.map_or(Some(true), has_ended)
}

fn list_keys(slot: usize) -> Option<Vec<Key>> {
    keys::read_present(slot, &mut Locks::new(0), |table| {
        let items = table.rows.items.iter();
        items.map(|item| Key::from(item.key())).collect()
    })
}

fn write_key(name: &str, key: &Key, requests: &mut Vec<u8>) -> Option<()> {
    let hash = hash_key(key);
    let mut held = Locks::new(0);
    let shard = lock_shard(hash, &mut held)?;
    let found = shard.get(hash, key);
    let found = found.map(|item| (values::to_bytes(item.value()), item.expiry()));
    let (bytes, expiry) = found.unwrap_or_default();
    let expiry = expiry.max(0).to_string();
    let start = [&b"CLUSTER"[..], b"SYNCSLOTS", b"HOTKEEP.KEY"];
    let words = [name.as_bytes(), key, expiry.as_bytes(), &bytes];
    bulks('*', 7, start.iter().chain(&words), requests)
}

async fn send_keys(target: &mut Target, name: &str, keys: Vec<Key>) -> Result<(), String> {
    let mut keys = keys.iter().peekable();
    while keys.peek().is_some() {
        let (mut requests, mut count) = (Vec::new(), 0);
        while requests.len() < PIECE
            && let Some(key) = keys.next()
        {
            until_free(|| write_key(name, key, &mut requests)).await;
            count += 1;
        }
        target.ask(&requests, count).await?;
    }
    Ok(())
}

pub fn end_silent() {
    let limit = now() - cluster::silence().as_millis() as i64;
    let mut moves = hold(&MOVES);
    let silent = moves.iter_mut().filter(|known| {
        let is_waiting = !known.is_export & (known.state == COPYING);
        is_waiting & (known.updated < limit)
    });
    silent.for_each(|known| known.fail(SILENT.into()));
}

fn begin(name: &Key, source: &Key, ranges: &[Key]) -> Result<(), String> {
    let ranges = find_ranges(ranges)?;
    let source = cluster::find_known(source).ok_or(NOT_READY)?;
    let slots = list_slots(&ranges);
    let is_ready = cluster::owns(&slots, source) && cluster::can_take();
    is_ready.then_some(()).ok_or(NOT_READY)?;
    let export = Export {
        name: String::from_utf8_lossy(name).into(),
        ranges,
        source,
        target: cluster::my_id(),
    };
    note_move(&mut hold(&MOVES), Move::new(&export, false));
    Ok(())
}

fn find_import<'a>(moves: &'a mut [Move], name: &[u8]) -> Option<&'a mut Move> {
    let mut moves = moves.iter_mut().filter(|known| !known.is_export);
    moves.find(|known| known.name.as_bytes() == name)
}

fn stage(name: &Key, key: &Key, [time, bytes]: [&Key; 2]) -> Result<(), String> {
    let is_gone = bytes.is_empty();
    let value = (!is_gone).then(|| migrate::read_value(time, bytes, true));
    let value = value.transpose()?;
    let mut moves = hold(&MOVES);
    let known = find_import(&mut moves, name);
    let known = known.filter(|known| known.state == COPYING).ok_or(ENDED)?;
    let slot = find_slot(key);
    let mut ranges = known.ranges.iter();
    let is_inside = ranges.any(|(first, last)| (*first..=*last).contains(&slot));
    is_inside.then_some(()).ok_or(NOT_READY)?;
    known.updated = now();
    Ok(known.stage(key, value, key.len() + bytes.len())?)
}

fn start_to_take(name: &Key, slots: &[usize]) -> Result<Staged, &'static str> {
    let mut moves = hold(&MOVES);
    let is_taken = cluster::owns(slots, cluster::my_id());
    let forgotten = [ENDED, OK][usize::from(is_taken)];
    let known = find_import(&mut moves, name).ok_or(forgotten)?;
    let is_copied = known.state == COPYING;
    let is_ready = cluster::owns(slots, known.source) && cluster::can_take();
    (is_copied && !is_ready).then(|| known.fail(LOST.into()));
    (is_copied && is_ready).then_some(()).ok_or(known.answer)?;
    known.change(TAKING, STILL_TAKING);
    Ok(known.take_staged())
}

fn give_up(name: &Key) {
    let mut moves = hold(&MOVES);
    let known = find_import(&mut moves, name).filter(|known| known.state == COPYING);
    known
        .into_iter()
        .for_each(|known| known.fail(GIVEN_UP.into()));
}

fn end_import(name: &Key) {
    let mut moves = hold(&MOVES);
    let known = find_import(&mut moves, name).into_iter();
    known.for_each(|known| known.change(SUCCESS, OK));
}

fn take(name: &Key, slots: &[usize], held: &mut Locks) -> Option<Result<(), String>> {
    keys::lock(slots.iter().copied(), held)?;
    let taken = start_to_take(name, slots).map(|staged| {
        let taken = cluster::take_slots(slots, staged, held);
        taken.map(|()| end_import(name))
    });
    taken.map_err(String::from).transpose()
}

pub fn receive(words: &[Key], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let done = match (&*words[0], &words[1..]) {
        (b"HOTKEEP.START", [name, source, ranges @ ..]) => begin(name, source, ranges),
        (b"HOTKEEP.KEY", [name, key, time, bytes]) => stage(name, key, [time, bytes]),
        (b"HOTKEEP.END", [name]) => {
            give_up(name);
            Ok(())
        }
        (b"HOTKEEP.TAKE", [name, _, ranges @ ..]) => match find_ranges(ranges) {
            Ok(ranges) => take(name, &list_slots(&ranges), held)?,
            Err(error) => Err(error),
        },
        _ => Err(SYNTAX_ERROR.into()),
    };
    replies.extend(done.map_or_else(|error| error, |()| OK.into()).into_bytes());
    Some(())
}

fn overlaps(one: &Range, other: &Range) -> bool {
    one.0 <= other.1 && other.0 <= one.1
}

fn is_number(word: &Key) -> bool {
    cluster::read_slot(word, "") != Err(NOT_A_NUMBER)
}

fn read_range(words: &[Key]) -> Result<Range, String> {
    let read = |word: &Key| cluster::read_slot(word, "").or(Err(cluster::NOT_A_SLOT));
    let first = read(&words[0])?;
    let last = read(words.get(1).ok_or(NO_LAST_SLOT)?)?;
    let error =
        format!("-ERR Start slot number {first} is greater than end slot number {last}.\r\n");
    (first <= last).then_some((first, last)).ok_or(error)
}

fn check_owner(cluster: &Cluster, (first, last): Range, owner: Option<Id>) -> Result<Id, String> {
    let mut owner = owner;
    for (slot, found) in (first..).zip(&cluster.owners[first..=last]) {
        let error = || format!("-ERR Slot {slot} has no node served.\r\n");
        let found = found.ok_or_else(error)?;
        let is_same = *owner.get_or_insert(found) == found;
        is_same.then_some(()).ok_or(TWO_SHARDS)?;
    }
    Ok(owner.unwrap_or(cluster.me))
}

fn check_apart(ranges: &[Range], range: Range) -> Result<(), String> {
    let other = ranges.iter().find(|other| overlaps(other, &range));
    other.map_or(Ok(()), |(start, end)| {
        let (first, last) = range;
        Err(format!(
            "-ERR Slot range {first}-{last} overlaps with previous range {start}-{end}.\r\n"
        ))
    })
}

fn read_ranges(cluster: &Cluster, words: &mut &[Key]) -> Result<Vec<Range>, String> {
    let mut ranges = Vec::new();
    let mut owner = None;
    while words.first().is_some_and(is_number) {
        let range = read_range(words)?;
        owner = Some(check_owner(cluster, range, owner)?);
        check_apart(&ranges, range)?;
        ranges.push(range);
        *words = &words[2..];
    }
    let owner = owner.ok_or(NO_RANGES)?;
    (owner == cluster.me)
        .then_some(ranges)
        .ok_or(NOT_MINE.into())
}

fn check_target(cluster: &Cluster, name: &[u8]) -> Result<(), String> {
    let mut ids = cluster.known_places().map(|(id, _)| id);
    let id = ids.find(|id| id.to_string().as_bytes() == name);
    let kind = ["Invalid", "Unknown"][usize::from(name.len() == ID_LENGTH)];
    let shown = shorten(name, usize::MAX);
    let shown = String::from_utf8_lossy(&shown);
    let id = id.ok_or(format!("-ERR {kind} node name: {shown}\r\n"))?;
    Ok((id != cluster.me).then_some(()).ok_or(TO_MYSELF)?)
}

fn take_word(words: &mut &[Key], expected: &[u8]) -> Outcome<()> {
    let word = words.split_off_first().ok_or(SYNTAX_ERROR)?;
    let is_expected = word.eq_ignore_ascii_case(expected);
    is_expected.then_some(()).ok_or(SYNTAX_ERROR)
}

fn check_state(cluster: &Cluster) -> Outcome<()> {
    (!cluster.is_replica())
        .then_some(())
        .ok_or(ONLY_PRIMARIES)?;
    let is_taken = cluster.open.values().map(|open| open.is_taken).max();
    is_taken.map_or(Ok(()), |is_taken| Err(BY_HAND[usize::from(is_taken)]))
}

pub fn check(cluster: &Cluster, mut words: &[Key]) -> Result<(), String> {
    check_state(cluster)?;
    let mut moved: Vec<Range> = Vec::new();
    while !words.is_empty() {
        take_word(&mut words, b"SLOTSRANGE")?;
        let ranges = read_ranges(cluster, &mut words)?;
        let is_moved = |range: &Range| moved.iter().any(|other| overlaps(other, range));
        (!ranges.iter().any(is_moved))
            .then_some(())
            .ok_or(TWO_MOVES)?;
        take_word(&mut words, b"NODE")?;
        check_target(cluster, words.split_off_first().ok_or(SYNTAX_ERROR)?)?;
        moved.extend(ranges);
    }
    Ok(())
}
