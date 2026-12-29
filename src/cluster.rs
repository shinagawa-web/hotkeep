use std::collections::BTreeSet;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use crate::slots::SLOTS;
use crate::{Key, Locks, NOT_A_NUMBER, Outcome, bulks, keys, parse_number, show_text};

pub const DISABLED: &str = "-ERR This instance has cluster support disabled\r\n";
const NOT_YET: &str = "-ERR This CLUSTER subcommand is not supported yet\r\n";
const TWO_SLOTS: &str = "-CROSSSLOT Keys in request don't hash to the same slot\r\n";
const NOT_SERVED: &str = "-CLUSTERDOWN Hash slot not served\r\n";
const BAD_SLOT: &str = "-ERR Invalid slot\r\n";
const BAD_SLOT_OR_COUNT: &str = "-ERR Invalid slot or number of keys\r\n";
const NOT_A_SLOT: &str = "-ERR Invalid or out of range slot\r\n";
const HALF_RANGE: &str = "-ERR wrong number of arguments for 'cluster|addslotsrange' command\r\n";

static IS_ON: AtomicBool = AtomicBool::new(false);
static SERVED: [AtomicBool; SLOTS] = [const { AtomicBool::new(false) }; SLOTS];

pub fn turn_on() {
    IS_ON.store(true, Relaxed);
}

pub fn is_on() -> bool {
    IS_ON.load(Relaxed)
}

fn is_served(slot: usize) -> bool {
    SERVED[slot].load(Relaxed)
}

pub fn check_slots(mut slots: impl Iterator<Item = usize>) -> Outcome<Option<usize>> {
    let Some(slot) = slots.next() else {
        return Ok(None);
    };
    if slots.any(|other| other != slot) {
        return Err(TWO_SLOTS);
    }
    is_served(slot).then_some(Some(slot)).ok_or(NOT_SERVED)
}

fn add_slots(words: &[Key], step: usize) -> Result<(), String> {
    let is_whole = words.len().is_multiple_of(step);
    is_whole.then_some(()).ok_or(HALF_RANGE)?;
    let mut added = BTreeSet::new();
    for range in words.chunks(step) {
        let first = read_slot(&range[0], NOT_A_SLOT).or(Err(NOT_A_SLOT))?;
        let last = read_slot(&range[step - 1], NOT_A_SLOT).or(Err(NOT_A_SLOT))?;
        let error =
            format!("-ERR start slot number {first} is greater than end slot number {last}\r\n");
        (first <= last).then_some(()).ok_or(error)?;
        for slot in first..=last {
            let busy = format!("-ERR Slot {slot} is already busy\r\n");
            (!is_served(slot)).then_some(()).ok_or(busy)?;
            let twice = format!("-ERR Slot {slot} specified multiple times\r\n");
            added.insert(slot).then_some(()).ok_or(twice)?;
        }
    }
    for slot in added {
        SERVED[slot].store(true, Relaxed);
    }
    Ok(())
}

fn describe() -> String {
    let served = (0..SLOTS).filter(|slot| is_served(*slot)).count();
    let state = ["fail", "ok"][usize::from(served == SLOTS)];
    let size = usize::from(served > 0);
    format!(
        "cluster_state:{state}\r\ncluster_slots_assigned:{served}\r\ncluster_slots_ok:{served}\r\n\
        cluster_slots_pfail:0\r\ncluster_slots_fail:0\r\ncluster_known_nodes:1\r\n\
        cluster_size:{size}\r\ncluster_current_epoch:0\r\ncluster_my_epoch:0\r\n"
    )
}

fn read_slot(text: &[u8], error: &'static str) -> Outcome<usize> {
    let slot = parse_number(text, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
    let slot = usize::try_from(slot).ok();
    slot.filter(|slot| *slot < SLOTS).ok_or(error)
}

fn read_slot_and_count(slot: &[u8], count: &[u8]) -> Outcome<(usize, usize)> {
    let count = parse_number(count, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
    let slot = read_slot(slot, BAD_SLOT_OR_COUNT)?;
    let count = usize::try_from(count).or(Err(BAD_SLOT_OR_COUNT))?;
    Ok((slot, count))
}

pub fn run(
    subcommand: &[u8],
    words: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match (subcommand, words, is_on()) {
        (b"ADDSLOTS" | b"ADDSLOTSRANGE", _, true) => {
            let step = 1 + usize::from(subcommand == b"ADDSLOTSRANGE");
            let error = add_slots(words, step).err();
            replies.extend(error.unwrap_or("+OK\r\n".into()).into_bytes());
        }
        (b"INFO", _, true) => show_text(&describe(), protocol, replies)?,
        (b"COUNTKEYSINSLOT", [slot], true) => match read_slot(slot, BAD_SLOT) {
            Ok(slot) => {
                let count = keys::read_present(slot, held, |table| table.rows.items.len())?;
                write!(replies, ":{count}\r\n").ok()?;
            }
            Err(error) => replies.extend(error.as_bytes()),
        },
        (b"GETKEYSINSLOT", [slot, count], true) => match read_slot_and_count(slot, count) {
            Ok((slot, count)) => keys::read_present(slot, held, |table| {
                let items = &table.rows.items;
                let count = count.min(items.len());
                let keys = items.iter().take(count).map(|item| &item.key);
                bulks('*', count, keys, replies)
            })??,
            Err(error) => replies.extend(error.as_bytes()),
        },
        (_, _, is_on) => replies.extend([DISABLED, NOT_YET][usize::from(is_on)].as_bytes()),
    }
    Some(())
}
