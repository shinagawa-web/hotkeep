use crate::cluster_state::{Cluster, Id};
use crate::{Key, NOT_A_NUMBER, Outcome, SYNTAX_ERROR, cluster, shorten};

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

type Range = (usize, usize);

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
