use std::io::Write;
use std::sync::LazyLock;

use crate::cluster::{self, NOT_A_SLOT, read_slot};
use crate::counts;
use crate::field_expiry::is_past;
use crate::keys::next_shard;
use crate::replicas::{field_time, leaves_ended};
use crate::slots::{SLOTS, find_slot};
use crate::{
    ERROR_LIMIT, FREE, Group, Hash, Key, Locks, NOT_A_NUMBER, Outcome, Row, Rows, SYNTAX_ERROR,
    Set, WRONG_TYPE, bulk, hash_key, lock_shard, parse_number, shard_count, shorten,
};

const DEFAULT_COUNT: usize = 10;
const MOST_IN_STEP: usize = 10_000;
pub const MOST_IN_LOCK: usize = 1000;
const SLOTS_LIKE_ITEM: usize = 16;
const SLOTS_FOR_ITEM: usize = 6;

pub const BAD_CURSOR: &str = "-ERR invalid cursor\r\n";
const BAD_CLUSTER_CURSOR: &str = "-ERR Invalid cursor\r\n";
const OTHER_SLOT: &str = "-ERR Cursor slot mismatch with SLOT argument\r\n";
const TWO_SLOTS: &str = "-ERR SLOT option can only be specified once\r\n";
const NO_VALUES: &str = "-ERR NOVALUES option can only be used in HSCAN\r\n";
const NO_SCORES: &str = "-ERR NOSCORES option can only be used in ZSCAN\r\n";
const KINDS: [&str; 7] = [
    "string", "hash", "list", "set", "zset", "pathhash", "stream",
];

const TAGS_FOR_ALL_SLOTS: u32 = 109_758;
static TAGS: LazyLock<Vec<u32>> = LazyLock::new(|| {
    let mut tags = vec![0; SLOTS];
    for tag in 0..TAGS_FOR_ALL_SLOTS {
        tags[find_slot(tag.to_string().as_bytes())] = tag;
    }
    tags
});

struct Options<'a> {
    pattern: Option<&'a [u8]>,
    count: usize,
    kind: Option<&'static str>,
    slot: Option<usize>,
    names_only: bool,
}

#[derive(Default)]
pub struct Found {
    count: usize,
    bulks: Vec<u8>,
}

impl Options<'_> {
    fn matches(&self, name: &[u8]) -> bool {
        self.pattern.is_none_or(|pattern| matches(pattern, name))
    }

    fn walk_table(
        &self,
        cursor: u64,
        left: usize,
        now: i64,
        held: &mut Locks,
        found: &mut Found,
    ) -> Option<(u64, usize)> {
        let mut table = lock_shard(cursor, held)?;
        let mut expired = Vec::new();
        let count = left.min(MOST_IN_LOCK);
        let (next, looked) = table.rows.walk(cursor as u32, count, |_, item| {
            let is_wanted = self.kind.is_none_or(|kind| kind == item.value().kind())
                && self.matches(item.key());
            if is_wanted && !item.is_unexpired_at(now) {
                expired.push(Key::from(item.key()));
            } else if is_wanted {
                found.add(item.key())?;
            }
            Some(())
        })?;
        let removed = expired.iter().filter(|_| !leaves_ended());
        let removed = removed.map(|key| table.remove(hash_key(key), key));
        let removed: Vec<_> = removed.collect();
        drop(table);
        drop(removed);
        Some(((cursor >> 32 << 32) + next, left.saturating_sub(looked)))
    }
}

impl Found {
    pub fn add(&mut self, bytes: &[u8]) -> Option<()> {
        self.count += 1;
        bulk(bytes, &mut self.bulks)
    }

    pub fn write(&self, cursor: &[u8], replies: &mut Vec<u8>) -> Option<()> {
        replies.extend(b"*2\r\n");
        bulk(cursor, replies)?;
        write!(replies, "*{}\r\n", self.count).ok()?;
        replies.extend(&self.bulks);
        Some(())
    }
}

impl<T: Row> Rows<T> {
    pub fn walk(
        &self,
        from: u32,
        count: usize,
        mut show: impl FnMut(usize, &T) -> Option<()>,
    ) -> Option<(u64, usize)> {
        let slots = self.index.len();
        if slots == 0 {
            let items = self.items.iter().enumerate();
            for (position, item) in items.filter(|(_, item)| item.hash() >= from) {
                show(position, item)?;
            }
            return Some((1 << 32, self.items.len()));
        }
        let first = self.first_slot(from);
        let mut last = slots.min(first + count * SLOTS_FOR_ITEM);
        let mut looked = 0;
        let mut slot = first;
        loop {
            let place = if slot < slots { slot } else { slot - slots };
            let content = self.index[place];
            if slot >= last && content == FREE {
                break;
            }
            if content != FREE {
                if looked >= count {
                    last = last.min(slot);
                }
                let position = (content & self.position_bits()) as usize;
                let item = &self.items[position];
                let wanted = self.first_slot(item.hash());
                let is_in_turn = (wanted <= place) == (slot < slots);
                if item.hash() >= from && wanted < last && is_in_turn {
                    show(position, item)?;
                    looked += 1;
                }
            }
            slot += 1;
        }
        let next = ((last as u64) << 32).div_ceil(slots as u64);
        Some((next, looked.max((last - first).div_ceil(SLOTS_LIKE_ITEM))))
    }
}

impl Hash {
    pub fn walk(
        &self,
        cursor: u64,
        count: usize,
        mut show: impl FnMut(&[u8], &[u8]) -> Option<()>,
    ) -> Option<u64> {
        let now = self.reading_time();
        let Hash::Large(large) = self.plain() else {
            self.visit(now, show)?;
            return Some(0);
        };
        let from = cursor.min(u32::MAX.into()) as u32;
        let walked = large.fields.walk(from, count, |position, field| {
            if is_past(self.expiry(position), now) {
                return Some(());
            }
            let (name, value) = field.pair();
            show(name, value)
        })?;
        Some(walked.0 % (1 << 32))
    }
}

pub fn keys(cursor: &[u8], options: &[Key], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let read = read_cursor(cursor).map_err(Vec::from);
    let read = read.and_then(|cursor| Ok((cursor, read_options(options, b"SCAN")?)));
    let (mut cursor, options) = match read {
        Ok(read) => read,
        Err(error) => {
            replies.extend(error);
            return Some(());
        }
    };
    let mut found = Found::default();
    let mut left = options.count;
    let end = (shard_count() as u64) << 32;
    let now = field_time();
    cursor = skip_unused(cursor, held);
    while cursor < end && left > 0 {
        (cursor, left) = options.walk_table(cursor, left, now, held, &mut found)?;
        cursor = skip_unused(cursor, held);
    }
    let next = if cursor < end { cursor } else { 0 };
    found.write(next.to_string().as_bytes(), replies)
}

fn skip_unused(cursor: u64, held: &Locks) -> u64 {
    let shard = next_shard((cursor >> 32) as usize, held);
    cursor.max((shard as u64) << 32)
}

pub fn cluster_keys(
    cursor: &[u8],
    options: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let (position, options) = match read_cluster_scan(cursor, options) {
        Ok(read) => read,
        Err(error) => {
            replies.extend(error);
            return Some(());
        }
    };
    let mut found = Found::default();
    let Some(position) = position else {
        let first = options.slot.unwrap_or(0);
        return found.write(show_cursor((first as u64) << 32).as_bytes(), replies);
    };
    let first = find_slot(cursor);
    let last = options.slot.unwrap_or(SLOTS - 1);
    let mut cursor = ((first as u64) << 32) + position;
    let end = (last as u64 + 1) << 32;
    let mut left = options.count;
    let now = field_time();
    while cursor < end && left > 0 {
        let after = options.walk_table(cursor, left, now, held, &mut found)?;
        let slot = (cursor >> 32) as usize;
        if slot != first && !cluster::is_here(slot) {
            break;
        }
        held.let_go();
        (cursor, left) = after;
    }
    let next = if cursor < end {
        show_cursor(cursor)
    } else {
        "0".to_string()
    };
    found.write(next.as_bytes(), replies)
}

fn show_cursor(cursor: u64) -> String {
    format!("{{{}}}{}", TAGS[(cursor >> 32) as usize], cursor as u32)
}

fn read_cluster_scan<'a>(
    cursor: &[u8],
    options: &'a [Key],
) -> Result<(Option<u64>, Options<'a>), Vec<u8>> {
    let mut position = None;
    if cursor != b"0" {
        let tag_end = cursor.iter().position(|byte| *byte == b'}');
        let tag_end = tag_end.ok_or(BAD_CLUSTER_CURSOR)?;
        let number = parse_number(&cursor[tag_end + 1..], 0..=u32::MAX.into());
        position = Some(number.ok_or(BAD_CLUSTER_CURSOR)? as u64);
    }
    let options = read_options(options, b"CLUSTERSCAN")?;
    let is_other = |slot| position.is_some() && slot != find_slot(cursor);
    if options.slot.is_some_and(is_other) {
        return Err(OTHER_SLOT.into());
    }
    Ok((position, options))
}

pub fn fields(
    name: &[u8],
    key: &[u8],
    cursor: &[u8],
    options: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let cursor = match read_cursor(cursor) {
        Ok(cursor) => cursor,
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    let hash = hash_key(key);
    let shard = lock_shard(hash, held)?;
    let kind = match name {
        b"HSCAN" => "hash",
        b"SSCAN" => "set",
        _ => "zset",
    };
    let group = match counts::found(shard.get(hash, key)).map(|item| item.value().group()) {
        Some(Ok(group)) if group.kind() == kind => group,
        Some(_) => {
            replies.extend(WRONG_TYPE.as_bytes());
            return Some(());
        }
        None => return Found::default().write(b"0", replies),
    };
    let options = match read_options(options, name) {
        Ok(options) => options,
        Err(error) => {
            replies.extend(error);
            return Some(());
        }
    };
    let with_values = name != b"SSCAN" && !options.names_only;
    let mut found = Found::default();
    let mut show = |name: &[u8], value: &[u8]| {
        if options.matches(name) {
            found.add(name)?;
            if with_values {
                found.add(value)?;
            }
        }
        Some(())
    };
    let mut next = 0;
    let from = cursor.min(u32::MAX.into()) as u32;
    let count = options.count.min(MOST_IN_LOCK);
    if let Group::SortedSet(set) = group {
        next = set.walk(from, count, show)?;
    } else if let Group::Set(Set::Large(large)) = group {
        let walked = large
            .members
            .walk(from, count, |_, member| show(&member.name, b""))?;
        next = walked.0 % (1 << 32);
    } else if let Group::Set(Set::Small(packed)) = group {
        packed.entries(0).try_for_each(|name| show(name, b""))?;
    } else if let Group::Set(Set::Whole(whole)) = group {
        whole.all().try_for_each(|name| show(&name, b""))?;
    } else if let Group::Hash(fields) = group {
        next = fields.walk(cursor, count, show)?;
    }
    found.write(next.to_string().as_bytes(), replies)
}

pub fn read_cursor(cursor: &[u8]) -> Outcome<u64> {
    let cursor = str::from_utf8(cursor).ok().and_then(|cursor| {
        let number = cursor.split('\0').next()?;
        let number = number.trim_start_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
        let number = number.parse::<i128>().ok()?;
        let is_near = (i64::MIN.into()..0).contains(&number);
        let is_plain = number.to_string() == cursor;
        let is_known = !(is_near && is_plain) && number.unsigned_abs() <= u64::MAX.into();
        is_known.then_some(number as u64)
    });
    cursor.ok_or(BAD_CURSOR)
}

fn read_options<'a>(words: &'a [Key], name: &[u8]) -> Result<Options<'a>, Vec<u8>> {
    let mut options = Options {
        pattern: None,
        count: DEFAULT_COUNT,
        kind: None,
        slot: None,
        names_only: false,
    };
    let mut rest = words.iter();
    while let Some(word) = rest.next() {
        if word.eq_ignore_ascii_case(b"NOVALUES") {
            if name != b"HSCAN" {
                return Err(NO_VALUES.into());
            }
            options.names_only = true;
            continue;
        }
        if word.eq_ignore_ascii_case(b"NOSCORES") {
            if name != b"ZSCAN" {
                return Err(NO_SCORES.into());
            }
            options.names_only = true;
            continue;
        }
        let value = rest.next().ok_or(SYNTAX_ERROR)?;
        match word.to_ascii_uppercase().as_slice() {
            b"MATCH" => options.pattern = Some(value),
            b"COUNT" => {
                let count = parse_number(value, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
                if count < 1 {
                    return Err(SYNTAX_ERROR.into());
                }
                options.count = (count as usize).min(MOST_IN_STEP);
            }
            b"SLOT" if name == b"CLUSTERSCAN" => {
                if options.slot.is_some() {
                    return Err(TWO_SLOTS.into());
                }
                options.slot = Some(read_slot(value, NOT_A_SLOT).or(Err(NOT_A_SLOT))?);
            }
            b"TYPE" if name == b"SCAN" || name == b"CLUSTERSCAN" => {
                let mut kinds = KINDS.into_iter();
                options.kind = kinds.find(|kind| value.eq_ignore_ascii_case(kind.as_bytes()));
                if options.kind.is_none() {
                    let name = shorten(value, ERROR_LIMIT);
                    return Err([b"-ERR unknown type name '", &*name, b"'\r\n"].concat());
                }
            }
            _ => return Err(SYNTAX_ERROR.into()),
        }
    }
    Ok(options)
}

const MOST_STARS: usize = 1000;

pub fn matches(pattern: &[u8], text: &[u8]) -> bool {
    if text.is_empty() && pattern.starts_with(b"**") {
        return false;
    }
    let special = pattern.iter().position(|byte| is_special(*byte));
    let (start, mut pattern) = pattern.split_at(special.unwrap_or(pattern.len()));
    let Some(mut text) = text.strip_prefix(start) else {
        return false;
    };
    let mut retry = None;
    let mut stars = 0;
    loop {
        if let [b'*', rest @ ..] = pattern {
            pattern = rest;
            if rest.starts_with(b"*") {
                continue;
            }
            stars += usize::from(!rest.is_empty());
            if stars > MOST_STARS {
                return false;
            }
            if is_plain(rest) {
                return text.ends_with(rest);
            }
            text = skip_to_first(rest, text);
            retry = Some((rest, text));
            continue;
        }
        let Some((byte, after)) = text.split_first() else {
            return pattern.is_empty();
        };
        let (is_match, rest) = match_byte(pattern, *byte);
        if is_match {
            (pattern, text) = (rest, after);
        } else if let Some((rest, start)) = retry {
            (pattern, text) = (rest, skip_to_first(rest, &start[1..]));
            retry = Some((pattern, text));
        } else {
            return false;
        }
    }
}

fn is_special(byte: u8) -> bool {
    matches!(byte, b'*' | b'?' | b'[' | b'\\')
}

pub fn is_plain(pattern: &[u8]) -> bool {
    !pattern.iter().any(|byte| is_special(*byte))
}

fn skip_to_first<'a>(pattern: &[u8], text: &'a [u8]) -> &'a [u8] {
    let first = pattern[0];
    let is_wanted = |byte: &u8| *byte == first || is_special(first);
    let place = text.iter().position(is_wanted);
    &text[place.unwrap_or(text.len())..]
}

fn match_byte(pattern: &[u8], byte: u8) -> (bool, &[u8]) {
    match pattern {
        [] => (false, pattern),
        [b'?', rest @ ..] => (true, rest),
        [b'[', rest @ ..] => match_set(rest, byte),
        [b'\\', wanted, rest @ ..] | [wanted, rest @ ..] => (*wanted == byte, rest),
    }
}

fn match_set(set: &[u8], byte: u8) -> (bool, &[u8]) {
    let mut rest = set.strip_prefix(b"^").unwrap_or(set);
    let is_inverted = rest.len() < set.len();
    let mut found = false;
    loop {
        let (first, last, after) = match rest {
            [] => break,
            [b']', after @ ..] => {
                rest = after;
                break;
            }
            [b'\\', one, after @ ..] => (one, one, after),
            [first, b'-', last, after @ ..] => (first, last, after),
            [one, after @ ..] => (one, one, after),
        };
        found |= (first.min(last)..=first.max(last)).contains(&&byte);
        rest = after;
    }
    (found != is_inverted, rest)
}
