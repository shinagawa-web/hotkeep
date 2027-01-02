use std::io::Write;
use std::time::Duration;

use crate::blocking::{is_stream_awaited, nothing, read_milliseconds};
use crate::measures::{SETTINGS, STREAM_ENTRIES};
use crate::stream::{Entry, Id, NewId, Rule, Stream, Trim};
use crate::{
    Group, Key, Locks, NOT_A_NUMBER, Outcome, SYNTAX_ERROR, Table, WRONG_TYPE, bulk, change_group,
    events, hash_key, lock_shard, missing, now, parse_number, server, stream_groups, wrong_number,
};

const INVALID_ID: &str = "-ERR Invalid stream ID specified as stream command argument\r\n";
const INVALID_START: &str = "-ERR invalid start ID for the interval\r\n";
const INVALID_END: &str = "-ERR invalid end ID for the interval\r\n";
const ZERO_ID: &str = "-ERR The ID specified in XADD must be greater than 0-0\r\n";
const WRONG_PAIRS: &str = "-ERR wrong number of arguments for 'xadd' command\r\n";
const TWO_LIMITS: &str =
    "-ERR syntax error, MAXLEN and MINID options at the same time are not compatible\r\n";
const LIMIT_WITHOUT_ABOUT: &str =
    "-ERR syntax error, LIMIT cannot be used without the special ~ option\r\n";
const LIMIT_ALONE: &str =
    "-ERR syntax error, LIMIT cannot be used without specifying a trimming strategy\r\n";
const NEGATIVE_LENGTH: &str = "-ERR The MAXLEN argument must be >= 0.\r\n";
const NEGATIVE_LIMIT: &str = "-ERR The LIMIT argument must be >= 0.\r\n";
const UNBALANCED: &str = "-ERR Unbalanced 'xread' list of streams: \
    for each stream key an ID or '$' must be specified.\r\n";
const UNBALANCED_GROUP: &str = "-ERR Unbalanced 'xreadgroup' list of streams: \
    for each stream key an ID or '>' must be specified.\r\n";
const GROUP_IN_XREAD: &str =
    "-ERR The GROUP option is only supported by XREADGROUP. You called XREAD instead.\r\n";
const NOACK_IN_XREAD: &str =
    "-ERR The NOACK option is only supported by XREADGROUP. You called XREAD instead.\r\n";
const NEW_IN_XREAD: &str = "-ERR The > ID can be specified only when calling XREADGROUP \
    using the GROUP <group> <consumer> option.\r\n";
pub const NO_KEY: &str = "-ERR no such key\r\n";
const SET_TOO_SMALL: &str =
    "-ERR The ID specified in XSETID is smaller than the target stream top item\r\n";
const NEGATIVE_ADDED: &str = "-ERR entries_added must be positive\r\n";
const ADDED_TOO_SMALL: &str = "-ERR The entries_added specified in XSETID is smaller than \
    the target stream length\r\n";
const DELETED_TOO_LARGE: &str = "-ERR The ID specified in XSETID is smaller than the provided \
    max_deleted_entry_id\r\n";
const BELOW_DELETED: &str = "-ERR The ID specified in XSETID is smaller than current \
    max_deleted_entry_id\r\n";
const PARTS_IN_A_TRIM: i64 = 100;
const ABOUT_LIMIT: i64 = 10000;
const MOST_IN_A_TRIM: i64 = 1_000_000;
const FULL_COUNT: usize = 10;

pub struct Read<'a> {
    pub keys: &'a [Key],
    pub timeout: Option<Duration>,
    pub ids: &'a [Key],
    pub count: usize,
    pub group: Option<[&'a Key; 2]>,
    pub acknowledges: bool,
}

fn read_digits(text: &[u8]) -> Outcome<u64> {
    let text = text.trim_ascii_start();
    let text = text.strip_prefix(b"+").unwrap_or(text);
    let is_number = text.iter().all(u8::is_ascii_digit);
    let text = str::from_utf8(text).ok().filter(|_| is_number);
    text.and_then(|text| text.parse().ok()).ok_or(INVALID_ID)
}

pub fn read_id(text: &[u8], sequence: u64) -> Outcome<Id> {
    let mut parts = text.splitn(2, |byte| *byte == b'-');
    let time = read_digits(parts.next().unwrap_or_default())?;
    let sequence = parts.next().map_or(Ok(sequence), read_digits)?;
    Ok(Id { time, sequence })
}

fn read_new_id(text: &[u8]) -> Outcome<NewId> {
    if text == b"*" {
        return Ok(NewId::Now(now() as u64));
    }
    if let Some(time) = text.strip_suffix(b"-*") {
        return Ok(NewId::At(read_digits(time)?));
    }
    Ok(NewId::Whole(read_id(text, 0)?))
}

pub fn read_start(text: &[u8]) -> Outcome<Id> {
    match text {
        b"-" => Ok(Id::default()),
        b"+" => Ok(Id::LAST),
        [b'(', id @ ..] => read_id(id, 0)?.next().ok_or(INVALID_START),
        _ => read_id(text, 0),
    }
}

pub fn read_end(text: &[u8]) -> Outcome<Id> {
    match text {
        b"-" => Ok(Id::default()),
        b"+" => Ok(Id::LAST),
        [b'(', id @ ..] => read_id(id, u64::MAX)?.previous().ok_or(INVALID_END),
        _ => read_id(text, u64::MAX),
    }
}

pub fn read_number(text: &[u8]) -> Outcome<i64> {
    parse_number(text, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)
}

fn read_size(text: &[u8], negative: &'static str) -> Outcome<usize> {
    usize::try_from(read_number(text)?).map_err(|_| negative)
}

pub fn count_or_all(count: i64) -> usize {
    if count > 0 {
        count as usize
    } else {
        usize::MAX
    }
}

fn check_next(rest: &[Key], adds: bool) -> Outcome<()> {
    match rest {
        [] => Ok(()),
        [id, ..] if adds => read_new_id(id).map(drop),
        _ => Err(SYNTAX_ERROR),
    }
}

fn usual_limit() -> usize {
    let limit = match SETTINGS[STREAM_ENTRIES].get() {
        0 => ABOUT_LIMIT,
        entries => entries.saturating_mul(PARTS_IN_A_TRIM),
    };
    limit.min(MOST_IN_A_TRIM) as usize
}

fn read_trim<'a>(words: &'a [Key], creates: &mut bool) -> Outcome<(Trim, &'a [Key])> {
    let mut trim = Trim::default();
    let mut limit = None;
    let adds = *creates;
    let mut rest = words;
    while let [word, after @ ..] = rest
        && word.first().is_some_and(u8::is_ascii_alphabetic)
    {
        rest = match (&*word.to_ascii_uppercase(), after) {
            (b"NOMKSTREAM", _) if *creates => {
                *creates = false;
                after
            }
            (b"LIMIT", [count, after @ ..]) => {
                limit = Some(read_size(count, NEGATIVE_LIMIT)?);
                after
            }
            (name @ (b"MAXLEN" | b"MINID"), [_, ..]) => {
                if !matches!(trim.rule, Rule::KeepAll) {
                    return Err(TWO_LIMITS);
                }
                let (value, after) = match after {
                    [sign, value, after @ ..] if matches!(&**sign, b"=" | b"~") => {
                        trim.whole_blocks = **sign == *b"~";
                        (value, after)
                    }
                    _ => (&after[0], &after[1..]),
                };
                trim.rule = match name {
                    b"MAXLEN" => Rule::Length(read_size(value, NEGATIVE_LENGTH)?),
                    _ => Rule::Least(read_id(value, 0)?),
                };
                after
            }
            _ => break,
        };
    }
    if limit.is_some() && !trim.whole_blocks {
        check_next(rest, adds)?;
        return Err(match trim.rule {
            Rule::KeepAll => LIMIT_ALONE,
            _ => LIMIT_WITHOUT_ABOUT,
        });
    }
    trim.limit = Some(limit.unwrap_or_else(usual_limit)).filter(|limit| *limit > 0);
    Ok((trim, rest))
}

pub fn find_new_id(words: &[Key]) -> Option<&[Key]> {
    let (_, rest) = read_trim(words, &mut true).ok()?;
    read_new_id(rest.first()?).is_ok().then_some(rest)
}

pub fn settle_trim(words: &[Key], stream: &Stream) -> Vec<Key> {
    let (mut settled, mut rest) = (Vec::new(), words);
    while let [word, after @ ..] = rest
        && word.first().is_some_and(u8::is_ascii_alphabetic)
    {
        let name = &*word.to_ascii_uppercase();
        let sign = after.first().map_or(&b""[..], |sign| &**sign);
        let length = match name {
            b"NOMKSTREAM" => 1,
            b"LIMIT" => 2,
            _ => 2 + usize::from([&b"="[..], b"~"].contains(&sign)),
        };
        let (taken, after) = rest.split_at(length);
        if sign == b"~" {
            let first = stream.blocks.front().map_or(Id::LAST, |block| block.first);
            let value = match name {
                b"MAXLEN" => stream.length.to_string().into_bytes(),
                _ => first.text(),
            };
            settled.extend([word.clone(), b"="[..].into(), value.into()]);
        } else if name != b"LIMIT" {
            settled.extend_from_slice(taken);
        }
        rest = after;
    }
    settled
}

pub fn find_keys(request: &[Key]) -> Option<&[Key]> {
    let mut rest = &request[1..];
    loop {
        let (word, after) = rest.split_first()?;
        let skipped = match &*word.to_ascii_uppercase() {
            b"NOACK" => 0,
            b"COUNT" | b"BLOCK" => 1,
            b"GROUP" => 2,
            b"STREAMS" => {
                let (keys, ids) = after.split_at(after.len() / 2);
                return (keys.len() == ids.len()).then_some(keys);
            }
            _ => return None,
        };
        rest = after.get(skipped..)?;
    }
}

pub fn show_keys<'a>(name: &[u8], request: &'a [Key]) -> Option<&'a [Key]> {
    let first = if name == b"XREADGROUP" { 4 } else { 1 };
    let mut parts = request[first..].splitn(2, |word| word.eq_ignore_ascii_case(b"STREAMS"));
    let after = parts.nth(1)?;
    match after {
        [] => None,
        [_] => find_keys(request).filter(|keys| !keys.is_empty()),
        _ => Some(&after[..after.len() / 2]),
    }
}

pub fn read_streams<'a>(name: &[u8], request: &'a [Key]) -> Outcome<Read<'a>> {
    let has_group = name == b"XREADGROUP";
    let mut read = Read {
        keys: &[],
        timeout: None,
        ids: &[],
        count: usize::MAX,
        group: None,
        acknowledges: true,
    };
    let mut rest = &request[1..];
    loop {
        let (word, after) = rest.split_first().ok_or(SYNTAX_ERROR)?;
        rest = match (&*word.to_ascii_uppercase(), after) {
            (b"COUNT", [count, after @ ..]) => {
                read.count = count_or_all(read_number(count)?);
                after
            }
            (b"BLOCK", [timeout, after @ ..]) => {
                read.timeout = Some(read_milliseconds(timeout)?);
                after
            }
            (b"GROUP", [group, consumer, after @ ..]) => {
                if !has_group {
                    return Err(GROUP_IN_XREAD);
                }
                read.group = Some([group, consumer]);
                after
            }
            (b"NOACK", _) => {
                has_group.then_some(()).ok_or(NOACK_IN_XREAD)?;
                read.acknowledges = false;
                after
            }
            (b"STREAMS", [_, ..]) => {
                (read.keys, read.ids) = after.split_at(after.len().div_ceil(2));
                if read.keys.len() == read.ids.len() {
                    return Ok(read);
                }
                return Err(if has_group {
                    UNBALANCED_GROUP
                } else {
                    UNBALANCED
                });
            }
            _ => return Err(SYNTAX_ERROR),
        };
    }
}

impl Table {
    pub fn stream(&self, key: &[u8]) -> Outcome<Option<&Stream>> {
        let item = self.get(hash_key(key), key);
        match item.map(|item| item.value().group()) {
            Some(Ok(Group::Stream(stream))) => Ok(Some(stream)),
            Some(_) => Err(WRONG_TYPE),
            None => Ok(None),
        }
    }

    pub fn has_new_entries(&self, key: &[u8], request: &[Key]) -> bool {
        let last = self.stream(key).ok().flatten().and_then(Stream::last_entry);
        let read = read_streams(b"XREAD", request).ok();
        last.zip(read).is_some_and(|(last, read)| {
            let mut pairs = read.keys.iter().zip(read.ids);
            pairs.any(|(other, id)| **other == *key && read_id(id, 0).is_ok_and(|id| id < last.id))
        })
    }
}

pub fn change<T>(
    key: &[u8],
    creates: bool,
    held: &mut Locks,
    change: impl FnOnce(&mut Stream) -> Outcome<(T, usize)>,
) -> Outcome<Option<Option<T>>> {
    let new = creates.then_some((|| Group::Stream(Box::default())) as fn() -> Group);
    let changed = change_group(key, new, held, |group| {
        let mut changed = Err(WRONG_TYPE);
        if let Group::Stream(stream) = group {
            changed = change(stream);
        }
        changed
    });
    changed.transpose()
}

pub fn note_news(key: &[u8], held: &mut Locks) {
    if is_stream_awaited()
        && let Some(table) = lock_shard(hash_key(key), held)
    {
        table.note_ready(key, "stream");
    }
}

pub fn write_entries(entries: &[Entry], replies: &mut Vec<u8>) -> Option<()> {
    write!(replies, "*{}\r\n", entries.len()).ok()?;
    entries.iter().try_for_each(|entry| entry.write(replies))
}

fn add(
    key: &[u8],
    words: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Outcome<Option<()>> {
    let mut creates = true;
    let (trim, rest) = read_trim(words, &mut creates)?;
    let (id, pairs) = rest.split_first().ok_or(WRONG_PAIRS)?;
    let wanted = read_new_id(id)?;
    if pairs.is_empty() || pairs.len() % 2 != 0 {
        return Err(WRONG_PAIRS);
    }
    if matches!(wanted, NewId::Whole(id) if id == Id::default()) {
        return Err(ZERO_ID);
    }
    let added = change(key, creates, held, |stream| {
        let id = stream.next_id(&wanted)?;
        stream.add(id, pairs);
        if stream.trim(&trim) > 0 {
            events::add("xtrim");
        }
        Ok((id, 1))
    })?;
    note_news(key, held);
    Ok(added.and_then(|id| match id {
        Some(id) => id.write(replies),
        None => {
            missing(protocol, replies);
            Some(())
        }
    }))
}

fn remove(
    key: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
    remove: impl FnOnce(&mut Stream) -> Outcome<usize>,
) -> Outcome<Option<()>> {
    let removed = change(key, false, held, |stream| Ok((remove(stream)?, 0)))?;
    Ok(removed.and_then(|count| write!(replies, ":{}\r\n", count.unwrap_or(0)).ok()))
}

fn delete(key: &[u8], ids: &[Key], held: &mut Locks, replies: &mut Vec<u8>) -> Outcome<Option<()>> {
    remove(key, held, replies, |stream| {
        let ids = ids.iter().map(|id| read_id(id, 0));
        let ids = ids.collect::<Outcome<Vec<_>>>()?;
        Ok(ids.into_iter().filter(|id| stream.remove(*id)).count())
    })
}

fn trim(key: &[u8], words: &[Key], held: &mut Locks, replies: &mut Vec<u8>) -> Outcome<Option<()>> {
    let (trim, rest) = read_trim(words, &mut false)?;
    if !rest.is_empty() {
        return Err(SYNTAX_ERROR);
    }
    remove(key, held, replies, |stream| Ok(stream.trim(&trim)))
}

pub fn look<T>(
    key: &[u8],
    held: &mut Locks,
    look: impl FnOnce(Option<&Stream>) -> Outcome<Option<T>>,
) -> Outcome<Option<T>> {
    let table = lock_shard(hash_key(key), held);
    table.map_or(Ok(None), |table| look(table.stream(key)?))
}

fn range(
    name: &[u8],
    [key, first, second]: [&Key; 3],
    options: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Outcome<Option<()>> {
    let is_reversed = name == b"XREVRANGE";
    let (start, end) = if is_reversed {
        (second, first)
    } else {
        (first, second)
    };
    let (start, end) = (read_start(start)?, read_end(end)?);
    let mut count = usize::MAX;
    for option in options.chunks(2) {
        match option {
            [word, number] if word.eq_ignore_ascii_case(b"COUNT") => {
                count = read_number(number)?.max(0) as usize;
            }
            _ => return Err(SYNTAX_ERROR),
        }
    }
    look(key, held, |stream| {
        let entries = match stream {
            Some(_) if count == 0 => {
                replies.extend(nothing(protocol).as_bytes());
                return Ok(Some(()));
            }
            Some(stream) if is_reversed => stream.reversed(start, end, count),
            Some(stream) => stream.range(start, end, count),
            None => Vec::new(),
        };
        Ok(write_entries(&entries, replies))
    })
}

fn read(
    request: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Outcome<Option<()>> {
    let read = read_streams(b"XREAD", request)?;
    let mut found = 0;
    let mut done = Some(());
    let mut shown = Vec::new();
    for (key, id) in read.keys.iter().zip(read.ids) {
        let shown = look(key, held, |stream| {
            if **id == *b">" {
                return Err(NEW_IN_XREAD);
            }
            let is_end = matches!(&**id, b"$" | b"+");
            let after = if is_end { None } else { read_id(id, 0)?.next() };
            let entries = match (stream, after) {
                (Some(stream), Some(start)) => stream.range(start, Id::LAST, read.count),
                (Some(stream), None) if **id == *b"+" => stream.range(stream.last, Id::LAST, 1),
                _ => Vec::new(),
            };
            if entries.is_empty() {
                return Ok(Some(()));
            }
            found += 1;
            let named = write_name(key, protocol, &mut shown);
            Ok(named.and_then(|()| write_entries(&entries, &mut shown)))
        })?;
        done = done.and(shown);
    }
    Ok(done.and_then(|()| write_found(found, &shown, protocol, replies)))
}

pub fn write_name(key: &[u8], protocol: i64, shown: &mut Vec<u8>) -> Option<()> {
    if protocol != 3 {
        shown.extend(b"*2\r\n");
    }
    bulk(key, shown)
}

pub fn write_found(found: usize, shown: &[u8], protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    if found == 0 {
        replies.extend(nothing(protocol).as_bytes());
        return Some(());
    }
    let kind = if protocol == 3 { '%' } else { '*' };
    write!(replies, "{kind}{found}\r\n").ok()?;
    replies.extend(shown);
    Some(())
}

pub fn read_new(
    request: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let done = read(request, protocol, held, replies);
    reply_error(done, replies)
}

pub fn meets_another_type(key: &[u8], keys: &[Key], held: &mut Locks) -> bool {
    let is_stream = look(key, held, |stream| Ok(stream.map(|_| ())));
    let mut keys = keys.iter();
    is_stream == Ok(Some(())) && keys.any(|key| look(key, held, |_| Ok(Some(()))).is_err())
}

pub fn set_ends(request: &mut [Key], count: usize, held: &mut Locks) -> Option<()> {
    let (before, ids) = request.split_at_mut(request.len() - count);
    let keys = &before[before.len() - count..];
    for (key, id) in keys.iter().zip(ids) {
        if matches!(&**id, b"$" | b"+") {
            let table = lock_shard(hash_key(key), held)?;
            let stream = table.stream(key).ok().flatten();
            *id = stream
                .map_or(Id::default(), |stream| stream.last)
                .text()
                .into();
        }
    }
    Some(())
}

fn set_last(
    key: &[u8],
    words: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Outcome<Option<()>> {
    let last = read_id(&words[0], 0)?;
    let (mut added, mut deleted) = (None, None);
    for option in words[1..].chunks(2) {
        match option {
            [word, count] if word.eq_ignore_ascii_case(b"ENTRIESADDED") => {
                added = Some(read_size(count, NEGATIVE_ADDED)?);
            }
            [word, id] if word.eq_ignore_ascii_case(b"MAXDELETEDID") => {
                deleted = Some(read_id(id, 0)?);
            }
            _ => return Err(SYNTAX_ERROR),
        }
    }
    if deleted.is_some_and(|deleted| deleted > last) {
        return Err(DELETED_TOO_LARGE);
    }
    let changed = change(key, false, held, |stream| {
        if last < stream.deleted {
            return Err(BELOW_DELETED);
        }
        if stream.last_entry().is_some_and(|entry| entry.id > last) {
            return Err(SET_TOO_SMALL);
        }
        if added.is_some_and(|added| added < stream.length) {
            return Err(ADDED_TOO_SMALL);
        }
        stream.last = last;
        stream.added = added.map_or(stream.added, |added| added as u64);
        stream.deleted = deleted.unwrap_or(stream.deleted);
        Ok(((), 1))
    })?;
    if matches!(changed, Some(None)) {
        return Err(NO_KEY);
    }
    replies.extend(b"+OK\r\n");
    Ok(changed.flatten())
}

fn describe(
    [subcommand, key]: [&Key; 2],
    options: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Outcome<Option<()>> {
    look(key, held, |stream| {
        let stream = stream.ok_or(NO_KEY)?;
        let is_full = |word: &Key| word.eq_ignore_ascii_case(b"FULL");
        let shown = match options {
            [] => None,
            [full] if is_full(full) => Some(FULL_COUNT),
            [full, word, count] if is_full(full) && word.eq_ignore_ascii_case(b"COUNT") => {
                Some(count_or_all(read_number(count)?))
            }
            _ => {
                replies.extend(b"-ERR unknown subcommand or wrong number of arguments for '");
                replies.extend(&**subcommand);
                replies.extend(b"'. Try XINFO HELP.\r\n");
                return Ok(Some(()));
            }
        };
        Ok(write_description(stream, shown, protocol, replies))
    })
}

fn write_description(
    stream: &Stream,
    shown: Option<usize>,
    protocol: i64,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let fields = if shown.is_some() { 9 } else { 10 };
    let (kind, parts) = if protocol == 3 { ('%', 1) } else { ('*', 2) };
    write!(replies, "{kind}{}\r\n", fields * parts).ok()?;
    let first = stream.first_entry();
    let first_id = first.as_ref().map_or(Id::default(), |entry| entry.id);
    let blocks = stream.blocks.len();
    for (name, number) in [
        ("length", stream.length as u64),
        ("radix-tree-keys", blocks as u64),
        ("radix-tree-nodes", blocks as u64 + 1),
    ] {
        bulk(name.as_bytes(), replies)?;
        write!(replies, ":{number}\r\n").ok()?;
    }
    bulk(b"last-generated-id", replies)?;
    bulk(&stream.last.text(), replies)?;
    bulk(b"max-deleted-entry-id", replies)?;
    bulk(&stream.deleted.text(), replies)?;
    bulk(b"entries-added", replies)?;
    write!(replies, ":{}\r\n", stream.added).ok()?;
    bulk(b"recorded-first-entry-id", replies)?;
    bulk(&first_id.text(), replies)?;
    if let Some(count) = shown {
        bulk(b"entries", replies)?;
        write_entries(&stream.range(Id::default(), Id::LAST, count), replies)?;
        bulk(b"groups", replies)?;
        return stream_groups::write_all(stream, count, protocol, replies);
    }
    bulk(b"groups", replies)?;
    write!(replies, ":{}\r\n", stream.groups.len()).ok()?;
    for (name, entry) in [("first-entry", first), ("last-entry", stream.last_entry())] {
        bulk(name.as_bytes(), replies)?;
        match entry {
            Some(entry) => entry.write(replies)?,
            None => missing(protocol, replies),
        }
    }
    Some(())
}

fn reply_error(done: Outcome<Option<()>>, replies: &mut Vec<u8>) -> Option<()> {
    done.unwrap_or_else(|error| {
        replies.extend(error.as_bytes());
        Some(())
    })
}

pub fn run(
    name: &[u8],
    request: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    if name == b"XINFO"
        && let Err(error) = server::check(name, request)
    {
        replies.extend(error);
        return Some(());
    }
    let is_group_info = matches!(request, [_, word, ..] if !word.eq_ignore_ascii_case(b"STREAM"));
    if stream_groups::NAMES.contains(&name) || name == b"XINFO" && is_group_info {
        return stream_groups::run(name, request, protocol, held, replies);
    }
    let done = match (name, request) {
        (b"XADD", [_, key, words @ ..]) if words.len() > 2 => {
            add(key, words, protocol, held, replies)
        }
        (b"XLEN", [_, key]) => look(key, held, |stream| {
            let length = stream.map_or(0, |stream| stream.length);
            Ok(write!(replies, ":{length}\r\n").ok())
        }),
        (b"XRANGE" | b"XREVRANGE", [_, key, first, second, options @ ..]) => {
            range(name, [key, first, second], options, protocol, held, replies)
        }
        (b"XDEL", [_, key, ids @ ..]) if !ids.is_empty() => delete(key, ids, held, replies),
        (b"XTRIM", [_, key, words @ ..]) if words.len() > 1 => trim(key, words, held, replies),
        (b"XSETID", [_, key, words @ ..]) if !words.is_empty() => {
            set_last(key, words, held, replies)
        }
        (b"XINFO", [_, subcommand, key, options @ ..]) => {
            describe([subcommand, key], options, protocol, held, replies)
        }
        _ => {
            wrong_number(name, replies);
            return Some(());
        }
    };
    reply_error(done, replies)
}
