use std::collections::BTreeSet;
use std::io::Write;
use std::mem;

use crate::blocking::nothing;
use crate::commands::split_keys;
use crate::counts;
use crate::keys::NO_KEY;
use crate::long_float::LongFloat;
use crate::sets::{COUNT_OUT_OF_RANGE, check_length, choose_positions};
use crate::sorted_set::NOT_A_FLOAT;
use crate::{
    Field, Group, Hash, Key, LargeList, List, Locks, NOT_A_COUNT, NOT_A_NUMBER, Outcome,
    SYNTAX_ERROR, WRONG_TYPE, allocated, bulk, bulks, change_group, change_group_at, change_list,
    find_range, from_start, hash_key, lock_all, lock_shard, missing, parse_number, push, random,
    read_list, read_positions, take, trim, wrong_number,
};

const STEP_NOT_FINITE: &str = "-ERR value is NaN or Infinity\r\n";
const VALUE_NOT_A_FLOAT: &str = "-ERR hash value is not a float\r\n";
const TOO_MANY: &str = "-ERR value is out of range\r\n";
const NO_POSITION: &str = "-ERR index out of range\r\n";
const RANK_ZERO: &str = "-ERR RANK can't be zero: use 1 to start from the first match, \
    2 from the second ... or use negative to start from the end of the list\r\n";
const NEGATIVE_COUNT: &str = "-ERR COUNT can't be negative\r\n";
const NEGATIVE_MAXLEN: &str = "-ERR MAXLEN can't be negative\r\n";
const NO_COUNT: &str = "-ERR count should be greater than 0\r\n";

struct Search {
    rank: i64,
    count: Option<usize>,
    most: usize,
}

impl Hash {
    pub fn pair(&self, position: usize) -> Option<(&[u8], &[u8])> {
        match self {
            Hash::Small(packed) | Hash::Timed(packed) if position < self.len() => {
                let place = position * 2;
                Some((packed.entry(place), packed.entry(place + 1)))
            }
            Hash::Small(_) | Hash::Timed(_) => None,
            Hash::Large(large) => large.fields.items.get(position).map(Field::pair),
            Hash::Expiring(expiring) => expiring.fields.pair(position),
        }
    }
}

impl List {
    fn enlarge_for(&mut self, value: &Key) {
        if matches!(self, List::Small(packed) if !packed.has_room(&[value])) {
            let mut large = LargeList::default();
            large.push(&mut self.take(0..self.len()), false);
            *self = List::Large(Box::new(large));
        }
    }

    fn replace(&mut self, position: usize, value: &mut Key) {
        self.enlarge_for(value);
        match self {
            List::Small(packed) => packed.replace(position..position + 1, &[value]),
            List::Large(large) => {
                large.memory += allocated(value.len());
                mem::swap(&mut large.values[position], value);
                large.memory -= allocated(value.len());
            }
        }
    }

    fn insert(&mut self, position: usize, value: &mut Key) {
        self.enlarge_for(value);
        match self {
            List::Small(packed) => packed.insert(position, &[value]),
            List::Large(large) => {
                large.memory += allocated(value.len());
                large.values.insert(position, mem::take(value));
            }
        }
    }

    fn find<'a>(
        &'a self,
        wanted: &'a [u8],
        from_end: bool,
        most: usize,
    ) -> Box<dyn Iterator<Item = usize> + 'a> {
        let length = self.len();
        let places = (0..most.min(length)).map(move |distance| place(distance, from_end, length));
        match self {
            List::Small(packed) => {
                Box::new(places.filter(move |position| packed.entry(*position) == wanted))
            }
            List::Large(large) => {
                Box::new(places.filter(move |position| *large.values[*position] == *wanted))
            }
        }
    }

    fn take_equal(&mut self, wanted: &[u8], from_end: bool, most: usize) -> Vec<Key> {
        let length = self.len();
        let List::Large(large) = self else {
            let found = self.find(wanted, from_end, length).take(most);
            let found = found.collect::<BTreeSet<_>>().into_iter().rev();
            return found
                .flat_map(|position| self.take(position..position + 1))
                .collect();
        };
        let mut kept = 0;
        for distance in 0..length {
            let position = place(distance, from_end, length);
            if distance - kept == most || *large.values[position] != *wanted {
                large.values.swap(position, place(kept, from_end, length));
                kept += 1;
            }
        }
        large.take(if from_end {
            0..length - kept
        } else {
            kept..length
        })
    }

    fn take_end(&mut self, in_front: bool) -> Vec<Key> {
        let position = place(0, !in_front, self.len());
        self.take(position..position + 1)
    }
}

fn place(distance: usize, from_end: bool, length: usize) -> usize {
    if from_end {
        length - 1 - distance
    } else {
        distance
    }
}

fn read_whole(text: &[u8]) -> Outcome<i64> {
    let number = parse_number(text, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
    if number == i64::MIN {
        return Err(COUNT_OUT_OF_RANGE);
    }
    Ok(number)
}

pub fn limit(count: u64) -> usize {
    if count == 0 {
        usize::MAX
    } else {
        count as usize
    }
}

pub fn reply_number(result: Outcome<Option<usize>>, replies: &mut Vec<u8>) -> Option<()> {
    match result {
        Ok(number) => write!(replies, ":{}\r\n", number.unwrap_or(0)).ok(),
        Err(error) => reply_text(error, replies),
    }
}

fn reply_text(text: &str, replies: &mut Vec<u8>) -> Option<()> {
    replies.extend(text.as_bytes());
    Some(())
}

pub fn read_fields(
    key: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
    read: impl FnOnce(&Hash, &mut Vec<u8>) -> Option<()>,
) -> Option<()> {
    let hash = hash_key(key);
    let shard = lock_shard(hash, held)?;
    match counts::found(shard.get_with_ended(hash, key)).map(|item| item.value.group()) {
        Some(Ok(Group::Hash(hash))) => read(hash, replies),
        Some(_) => reply_text(WRONG_TYPE, replies),
        None => read(&Hash::default(), replies),
    }
}

fn change_present<T>(
    key: &[u8],
    held: &mut Locks,
    change: impl FnOnce(&mut List) -> Outcome<T>,
) -> Option<Outcome<Option<T>>> {
    change_group(key, None, held, |group| match group {
        Group::List(list) => Ok((change(list)?, 1)),
        _ => Err(WRONG_TYPE),
    })
}

pub fn value_length(
    key: &[u8],
    field: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    read_fields(key, held, replies, |hash, replies| {
        reply_number(Ok(hash.get(field).map(<[u8]>::len)), replies)
    })
}

pub fn add_float(
    key: &[u8],
    field: &mut Key,
    step: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let step = match LongFloat::read(step) {
        Some(step) if step.is_finite() => step,
        Some(_) => return reply_text(STEP_NOT_FINITE, replies),
        None => return reply_text(NOT_A_FLOAT, replies),
    };
    let new = || Group::Hash(Hash::default());
    let changed = change_group_at(key, Some(new), None, held, |group, now| {
        let Group::Hash(hash) = group else {
            return Err(WRONG_TYPE);
        };
        let before = hash.get_at(field, now).unwrap_or(b"0");
        let before = LongFloat::read(before).ok_or(VALUE_NOT_A_FLOAT)?;
        let sum = before.show_sum(step)?;
        hash.set(&mut [mem::take(field), sum.as_bytes().into()], None, now);
        Ok((sum, 1))
    })?;
    match changed {
        Ok(sum) => bulk(sum?.as_bytes(), replies),
        Err(error) => reply_text(error, replies),
    }
}

pub fn pick(
    key: &[u8],
    options: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let (count, with_values) = match read_pick(options, b"WITHVALUES") {
        Ok(options) => options,
        Err(error) => return reply_text(error, replies),
    };
    read_fields(key, held, replies, |hash, replies| {
        let unexpired = hash.find_all_unexpired();
        let length = unexpired.as_ref().map_or(hash.len(), Vec::len);
        let pair = |position| match &unexpired {
            Some(places) => hash.pair(*places.get(position)?),
            None => hash.pair(position),
        };
        let Some(count) = count else {
            match pair(random() % length.max(1)) {
                Some((field, _)) => bulk(field, replies)?,
                None => missing(protocol, replies),
            }
            return Some(());
        };
        let positions = choose_positions(count, length)?;
        let in_pairs = with_values && protocol == 3;
        let parts = 1 + usize::from(with_values && !in_pairs);
        let start = replies.len();
        write!(replies, "*{}\r\n", positions.len() * parts).ok()?;
        for position in positions {
            let (field, value) = pair(position)?;
            if in_pairs {
                replies.extend(b"*2\r\n");
            }
            bulk(field, replies)?;
            if with_values {
                bulk(value, replies)?;
            }
            check_length(count, start, replies)?;
        }
        Some(())
    })
}

pub fn read_pick(options: &[Key], with: &[u8]) -> Outcome<(Option<i64>, bool)> {
    let Some((count, options)) = options.split_first() else {
        return Ok((None, false));
    };
    let count = read_whole(count)?;
    let with_values = match options {
        [] => false,
        [option] if option.eq_ignore_ascii_case(with) => true,
        _ => return Err(SYNTAX_ERROR),
    };
    if with_values && count.unsigned_abs() > i64::MAX as u64 / 2 {
        return Err(TOO_MANY);
    }
    Ok((Some(count), with_values))
}

pub fn replace(
    key: &[u8],
    position: &[u8],
    value: &mut Key,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let replaced = change_present(key, held, |list| {
        let position = parse_number(position, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
        let position = usize::try_from(from_start(position, list.len()));
        let position = position.ok().filter(|position| *position < list.len());
        list.replace(position.ok_or(NO_POSITION)?, value);
        Ok("+OK\r\n")
    })?;
    let reply = replaced.map_or_else(|error| error, |done| done.unwrap_or(NO_KEY));
    reply_text(reply, replies)
}

pub fn remove(
    key: &[u8],
    count: &[u8],
    value: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let removed = match read_whole(count) {
        Ok(count) => change_list(key, false, held, |list| {
            list.take_equal(value, count < 0, limit(count.unsigned_abs()))
        })?,
        Err(error) => Err(error),
    };
    let count = removed.map(|removed| removed.map(|removed| removed.len()));
    reply_number(count, replies)
}

pub fn insert(
    key: &[u8],
    side: &[u8],
    next_to: &[u8],
    value: &mut Key,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let after = side.eq_ignore_ascii_case(b"AFTER");
    if !after && !side.eq_ignore_ascii_case(b"BEFORE") {
        return reply_text(SYNTAX_ERROR, replies);
    }
    let inserted = change_present(key, held, |list| {
        let found = list.find(next_to, false, list.len()).next();
        list.insert(found.ok_or(":-1\r\n")? + usize::from(after), value);
        Ok(list.len())
    })?;
    reply_number(inserted, replies)
}

pub fn find(
    key: &[u8],
    value: &[u8],
    options: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let Search { rank, count, most } = match read_search(options) {
        Ok(search) => search,
        Err(error) => return reply_text(error, replies),
    };
    read_list(key, held, replies, |list, replies| {
        let skipped = rank.unsigned_abs() as usize - 1;
        let mut found = list.find(value, rank < 0, most).skip(skipped);
        let Some(count) = count else {
            match found.next() {
                Some(position) => write!(replies, ":{position}\r\n").ok()?,
                None => missing(protocol, replies),
            }
            return Some(());
        };
        let found = found.take(count).collect::<Vec<_>>();
        write!(replies, "*{}\r\n", found.len()).ok()?;
        for position in found {
            write!(replies, ":{position}\r\n").ok()?;
        }
        Some(())
    })
}

fn read_search(options: &[Key]) -> Outcome<Search> {
    let mut search = Search {
        rank: 1,
        count: None,
        most: usize::MAX,
    };
    for option in options.chunks(2) {
        let [name, number] = option else {
            return Err(SYNTAX_ERROR);
        };
        let positive = parse_number(number, 0..=i64::MAX).map(|number| limit(number as u64));
        match name.to_ascii_uppercase().as_slice() {
            b"RANK" => search.rank = read_whole(number)?,
            b"COUNT" => search.count = Some(positive.ok_or(NEGATIVE_COUNT)?),
            b"MAXLEN" => search.most = positive.ok_or(NEGATIVE_MAXLEN)?,
            _ => return Err(SYNTAX_ERROR),
        }
        if search.rank == 0 {
            return Err(RANK_ZERO);
        }
    }
    Ok(search)
}

pub fn push_present(
    key: &[u8],
    values: &mut [Key],
    in_front: bool,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let pushed = change_list(key, false, held, |list| {
        list.push(values, in_front);
        list.len()
    })?;
    reply_number(pushed, replies)
}

pub fn read_ends(ends: [&[u8]; 2]) -> Outcome<[bool; 2]> {
    let is_known =
        |end: &&[u8]| end.eq_ignore_ascii_case(b"LEFT") || end.eq_ignore_ascii_case(b"RIGHT");
    let in_front = ends.map(|end| end.eq_ignore_ascii_case(b"LEFT"));
    let all_known = ends.iter().all(is_known);
    all_known.then_some(in_front).ok_or(SYNTAX_ERROR)
}

pub fn move_value(
    keys: [&[u8]; 2],
    ends: [&[u8]; 2],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let [from_front, to_front] = match read_ends(ends) {
        Ok(ends) => ends,
        Err(error) => return reply_text(error, replies),
    };
    lock_all(keys.iter(), held)?;
    let [source, target] = keys;
    let moved = if source == target {
        change_present(source, held, |list| {
            let mut taken = list.take_end(from_front);
            bulk(&taken[0], replies);
            list.push(&mut taken, to_front);
            Ok(())
        })?
    } else {
        let taken = match (kind(source, held)?, kind(target, held)?) {
            ("none", _) => Ok(None),
            ("list", "list" | "none") => take(source, 1, from_front, held)?,
            _ => Err(WRONG_TYPE),
        };
        match taken {
            Ok(Some(mut taken)) => {
                bulk(&taken[0], replies)?;
                lock_shard(hash_key(source), held)?.count_changes(-1);
                change_list(target, true, held, |list| list.push(&mut taken, to_front))?
            }
            Ok(None) => Ok(None),
            Err(error) => Err(error),
        }
    };
    match moved {
        Ok(Some(())) => {}
        Ok(None) => missing(protocol, replies),
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

pub fn pop_first(
    count: &[u8],
    arguments: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let (keys, in_front, most) = match read_pop(count, arguments) {
        Ok(options) => options,
        Err(error) => return reply_text(error, replies),
    };
    pop_from(keys, in_front, Some(most), protocol, held, replies)
}

pub fn pop_from(
    keys: &[Key],
    in_front: bool,
    most: Option<usize>,
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    lock_all(keys.iter(), held)?;
    for key in keys {
        match take(key, most.unwrap_or(1), in_front, held)? {
            Ok(Some(values)) if most.is_none() => {
                return bulks('*', 2, [key, &values[0]].iter(), replies);
            }
            Ok(Some(values)) => {
                replies.extend(b"*2\r\n");
                bulk(key, replies)?;
                return bulks('*', values.len(), values.iter(), replies);
            }
            Ok(None) => {}
            Err(error) => return reply_text(error, replies),
        }
    }
    reply_text(nothing(protocol), replies)
}

pub fn read_pop<'a>(count: &[u8], arguments: &'a [Key]) -> Outcome<(&'a [Key], bool, usize)> {
    let (keys, options) = split_keys(count, arguments, SYNTAX_ERROR)?;
    let (side, options) = options.split_first().ok_or(SYNTAX_ERROR)?;
    let in_front = side.eq_ignore_ascii_case(b"LEFT");
    if !in_front && !side.eq_ignore_ascii_case(b"RIGHT") {
        return Err(SYNTAX_ERROR);
    }
    match options {
        [] => Ok((keys, in_front, 1)),
        [name, most, others @ ..] if name.eq_ignore_ascii_case(b"COUNT") => {
            let most = parse_number(most, 1..=i64::MAX).ok_or(NO_COUNT)?;
            let options = (keys, in_front, most as usize);
            others.is_empty().then_some(options).ok_or(SYNTAX_ERROR)
        }
        _ => Err(SYNTAX_ERROR),
    }
}

fn kind(key: &[u8], held: &mut Locks) -> Option<&'static str> {
    let hash = hash_key(key);
    let shard = lock_shard(hash, held)?;
    let item = shard.get(hash, key);
    Some(item.map_or("none", |item| item.value.kind()))
}

pub fn run(
    name: &[u8],
    request: &mut [Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match (name, &mut *request) {
        (b"LPUSH" | b"RPUSH", [_, key, values @ ..]) if !values.is_empty() => {
            push(key, values, name == b"LPUSH", held, replies)?
        }
        (b"LPOP" | b"RPOP", [_, key]) => match take(key, 1, name == b"LPOP", held)? {
            Ok(Some(values)) => bulk(&values[0], replies)?,
            Ok(None) => missing(protocol, replies),
            Err(error) => replies.extend(error.as_bytes()),
        },
        (b"LPOP" | b"RPOP", [_, key, count]) => {
            let taken = match parse_number(count, 0..=i64::MAX) {
                Some(count) => take(key, count as usize, name == b"LPOP", held)?,
                None => Err(NOT_A_COUNT),
            };
            match taken {
                Ok(Some(values)) => bulks('*', values.len(), values.iter(), replies)?,
                Ok(None) if protocol == 2 => replies.extend(b"*-1\r\n"),
                Ok(None) => missing(protocol, replies),
                Err(error) => replies.extend(error.as_bytes()),
            }
        }
        (b"LLEN", [_, key]) => read_list(key, held, replies, |list, replies| {
            write!(replies, ":{}\r\n", list.len()).ok()
        })?,
        (b"LINDEX", [_, key, position]) => read_list(key, held, replies, |list, replies| {
            match parse_number(position, i64::MIN..=i64::MAX) {
                None if list.len() > 0 => replies.extend(NOT_A_NUMBER.as_bytes()),
                position => match position.and_then(|position| {
                    list.get(from_start(position, list.len()).try_into().ok()?)
                }) {
                    Some(value) => bulk(value, replies)?,
                    None => missing(protocol, replies),
                },
            }
            Some(())
        })?,
        (b"LRANGE" | b"LTRIM", [_, key, first, last]) => match read_positions(first, last) {
            Some(positions) if name == b"LRANGE" => {
                read_list(key, held, replies, |list, replies| {
                    list.write(find_range(positions, list.len()), replies)
                })?
            }
            Some(positions) => trim(key, positions, held, replies)?,
            None => replies.extend(NOT_A_NUMBER.as_bytes()),
        },
        (b"LSET", [_, key, position, value]) => replace(key, position, value, held, replies)?,
        (b"LREM", [_, key, count, value]) => remove(key, count, value, held, replies)?,
        (b"LINSERT", [_, key, side, next_to, value]) => {
            insert(key, side, next_to, value, held, replies)?
        }
        (b"LPOS", [_, key, value, options @ ..]) => {
            find(key, value, options, protocol, held, replies)?
        }
        (b"LPUSHX" | b"RPUSHX", [_, key, values @ ..]) if !values.is_empty() => {
            push_present(key, values, name == b"LPUSHX", held, replies)?
        }
        (b"LMOVE", [_, source, target, from, to]) => {
            move_value([source, target], [from, to], protocol, held, replies)?
        }
        (b"LMPOP", [_, count, arguments @ ..]) if arguments.len() > 1 => {
            pop_first(count, arguments, protocol, held, replies)?
        }
        (b"RPOPLPUSH", [_, source, target]) => {
            let ends: [&[u8]; 2] = [b"RIGHT", b"LEFT"];
            move_value([source, target], ends, protocol, held, replies)?
        }
        _ => wrong_number(name, replies),
    }
    Some(())
}
