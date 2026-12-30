use std::collections::BTreeMap;
use std::io::Write;
use std::ops::Bound::{Excluded, Included, Unbounded};
use std::ops::Range;
use std::{iter, mem};

use crate::scan::{BAD_CURSOR, Found, MOST_IN_LOCK, matches, read_cursor};
use crate::{
    Group, Hash, Key, Locks, NEVER, NOT_A_NUMBER, Outcome, SYNTAX_ERROR, WRONG_TYPE, allocated,
    bulk, change_group, missing, parse_number, read_hexadecimal,
};

const PATHS_MEMORY: usize = 32;
const PATH_MEMORY: usize = 96;
const DEFAULT_COUNT: usize = 10;
const TOO_SMALL: [&str; 2] = [
    "-ERR value is out of range, value must between 0 and 9223372036854775807\r\n",
    "-ERR value is out of range, value must between 1 and 9223372036854775807\r\n",
];
const OTHER_PREFIX: &str = "-ERR cursor does not belong to the requested prefix\r\n";

type Given<'a> = Option<(&'a [Key], usize)>;

#[derive(Clone, Default)]
pub struct PathHash {
    pub paths: BTreeMap<Key, Hash>,
    memory: usize,
}

impl PathHash {
    pub fn len(&self) -> usize {
        self.paths.len()
    }

    pub fn memory(&self) -> usize {
        PATHS_MEMORY + self.memory
    }

    pub fn set(&mut self, path: &mut Key, pairs: &mut [Key]) -> Vec<Key> {
        let room = PATH_MEMORY + allocated(path.len());
        let fields = self.paths.entry(mem::take(path)).or_insert_with(|| {
            self.memory += room + Hash::default().memory();
            Hash::default()
        });
        self.memory -= fields.memory();
        fields.reserve(pairs);
        let pairs = pairs.as_chunks_mut().0.iter_mut();
        let replaced = pairs.filter_map(|pair| fields.insert(pair).1).collect();
        self.memory += fields.memory();
        replaced
    }

    fn remove(&mut self, path: &[u8]) -> Option<Hash> {
        let fields = self.paths.remove(path)?;
        self.memory -= PATH_MEMORY + allocated(path.len()) + fields.memory();
        Some(fields)
    }

    fn remove_fields(&mut self, path: &[u8], names: &[Key]) -> Option<Vec<Key>> {
        let fields = self.paths.get_mut(path)?;
        self.memory -= fields.memory();
        let now = fields.reading_time();
        let removed = names.iter().filter_map(|name| fields.remove(name, now));
        let removed = removed.collect();
        self.memory += fields.memory();
        if fields.len() == 0 {
            self.remove(path);
        }
        Some(removed)
    }

    fn starting_with(&self, prefix: &[u8]) -> impl Iterator<Item = &Key> {
        let paths = self.paths.range::<[u8], _>((Included(prefix), Unbounded));
        let paths = paths.map(|(path, _)| path);
        paths.take_while(move |path| path.starts_with(prefix))
    }

    fn prefixes(&self, query: &[u8], limit: Option<usize>) -> impl Iterator<Item = (&Key, &Hash)> {
        let mut limit = limit;
        iter::from_fn(move || {
            loop {
                let start = &query[..limit?];
                let mut before = self.paths.range::<[u8], _>((Unbounded, Included(start)));
                let (path, fields) = before.next_back()?;
                let same = path.iter().zip(start).take_while(|(a, b)| a == b).count();
                limit = Some(same);
                if same == path.len() {
                    limit = same.checked_sub(1);
                    return Some((path, fields));
                }
            }
        })
    }
}

fn read_number(word: Option<&Key>, least: usize) -> Outcome<usize> {
    let word = word.ok_or(SYNTAX_ERROR)?;
    let number = parse_number(word, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
    let number = usize::try_from(number).ok();
    let number = number.filter(|number| *number >= least);
    number.ok_or(TOO_SMALL[least])
}

fn count_words(words: &[Key], each: usize) -> Outcome<usize> {
    let name = words.first();
    let name = name.filter(|name| name.eq_ignore_ascii_case(b"FIELDS"));
    name.ok_or(SYNTAX_ERROR)?;
    let end = read_number(words.get(1), 1)?.saturating_mul(each);
    let end = Some(end.saturating_add(2));
    end.filter(|end| *end <= words.len()).ok_or(SYNTAX_ERROR)
}

fn read_groups(words: &[Key], each: usize) -> Outcome<Vec<Range<usize>>> {
    let mut groups = Vec::new();
    let mut start = 0;
    while start < words.len() {
        let end = start + 1 + count_words(&words[start + 1..], each)?;
        groups.push(start..end);
        start = end;
    }
    Ok(groups)
}

fn read_options<'a, const N: usize>(
    names: [&[&str]; N],
    mut words: &'a [Key],
) -> Outcome<[Given<'a>; N]> {
    let mut given = [None; N];
    while let Some(word) = words.first() {
        let name = word.to_ascii_uppercase();
        let is_wanted = |names: &&[&str]| names.iter().any(|wanted| wanted.as_bytes() == name);
        let place = names.iter().position(is_wanted);
        let place = place.filter(|place| given[*place].is_none());
        let place = place.ok_or(SYNTAX_ERROR)?;
        let (end, number) = match &*name {
            b"FIELDS" => (count_words(words, 1)?, 0),
            b"COUNT" => (2, read_number(words.get(1), 1)?),
            b"MAXPATHLEN" => (2, read_number(words.get(1), 0)?),
            b"MATCH" | b"PREFIX" => (2, 0),
            _ => (1, 0),
        };
        let (used, rest) = words.split_at_checked(end).ok_or(SYNTAX_ERROR)?;
        given[place] = Some((used, number));
        words = rest;
    }
    Ok(given)
}

fn number_or(given: Given, other: usize) -> usize {
    given.map_or(other, |given| given.1)
}

fn read_path_cursor(cursor: &[u8]) -> Outcome<Option<Vec<u8>>> {
    if cursor == b"0" {
        return Ok(None);
    }
    let digits = cursor.strip_prefix(b"1:").ok_or(BAD_CURSOR)?;
    let bytes = digits.chunks(2).map(read_hexadecimal);
    let path = bytes.map(|read| Some(read?.0)).collect::<Option<_>>();
    path.map(Some).ok_or(BAD_CURSOR)
}

fn use_paths(
    key: &[u8],
    creates: bool,
    held: &mut Locks,
    replies: &mut Vec<u8>,
    mut act: impl FnMut(&mut PathHash, &mut Vec<u8>) -> Option<usize>,
) -> Option<()> {
    let new = creates.then_some((|| Group::Paths(Box::default())) as fn() -> Group);
    let used = change_group(key, new, held, |group| match group {
        Group::Paths(paths) => {
            let changed = act(paths, replies);
            Ok((changed.map(drop), changed.unwrap_or(0)))
        }
        _ => Err(WRONG_TYPE),
    })?;
    match used {
        Ok(Some(done)) => return done,
        Ok(None) => drop(act(&mut PathHash::default(), replies)?),
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

fn show_all(fields: &Hash, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let (kind, each) = if protocol == 3 { ('%', 1) } else { ('*', 2) };
    write!(replies, "{kind}{}\r\n", fields.len() * each).ok()?;
    fields.visit(NEVER, |name, value| {
        bulk(name, replies)?;
        bulk(value, replies)
    })
}

fn show_some(
    fields: Option<&Hash>,
    names: &[Key],
    protocol: i64,
    replies: &mut Vec<u8>,
) -> Option<()> {
    for name in names {
        match fields.and_then(|fields| fields.get(name)) {
            Some(value) => bulk(value, replies)?,
            None => missing(protocol, replies),
        }
    }
    Some(())
}

fn set(
    name: &[u8],
    key: &[u8],
    mut words: &mut [Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Outcome<Option<()>> {
    let condition = match &*words[1].to_ascii_uppercase() {
        b"FNX" if name == b"PHSET" => Some(false),
        b"FXX" if name == b"PHSET" => Some(true),
        _ => None,
    };
    if condition.is_some() {
        words.swap(0, 1);
        words = &mut words[1..];
    }
    let groups = if name == b"PHSET" {
        let end = Some(1 + count_words(&words[1..], 2)?);
        let end = end.filter(|end| *end == words.len()).ok_or(SYNTAX_ERROR)?;
        iter::once(0..end).collect()
    } else {
        read_groups(words, 2)?
    };
    let mut replaced = Vec::new();
    let creates = condition != Some(true);
    Ok(use_paths(key, creates, held, replies, |paths, replies| {
        if let Some(wanted) = condition {
            let fields = paths.paths.get(&words[0]);
            let is_present = |name| fields.is_some_and(|fields| fields.get(name).is_some());
            let mut names = words[3..].iter().step_by(2);
            if !names.all(|name| is_present(name) == wanted) {
                missing(protocol, replies);
                return Some(0);
            }
        }
        for group in &groups {
            let (path, words) = words[group.clone()].split_first_mut()?;
            replaced.extend(paths.set(path, &mut words[2..]));
        }
        replies.extend(b"+OK\r\n");
        Some(groups.iter().map(|group| (group.len() - 3) / 2).sum())
    }))
}

fn show_prefixes(
    key: &[u8],
    query: &[u8],
    words: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Outcome<Option<()>> {
    let names: [&[&str]; 5] = [
        &["LENGTHS"],
        &["EXCLUDESELF"],
        &["WITHVALUES", "FIELDS"],
        &["COUNT"],
        &["MAXPATHLEN"],
    ];
    let [lengths, without_self, values, count, longest] = read_options(names, words)?;
    let limit = query.len().checked_sub(usize::from(without_self.is_some()));
    let limit = limit.map(|limit| limit.min(number_or(longest, usize::MAX)));
    let count = number_or(count, usize::MAX);
    Ok(use_paths(key, false, held, replies, |paths, replies| {
        let found: Vec<_> = paths.prefixes(query, limit).take(count).collect();
        write!(replies, "*{}\r\n", found.len()).ok()?;
        for (path, fields) in found {
            if values.is_some() {
                replies.extend(b"*2\r\n");
            }
            if lengths.is_some() {
                write!(replies, ":{}\r\n", path.len()).ok()?;
            } else {
                bulk(path, replies)?;
            }
            match values {
                Some(([_, _, names @ ..], _)) => {
                    write!(replies, "*{}\r\n", names.len()).ok()?;
                    show_some(Some(fields), names, protocol, replies)?;
                }
                Some(_) => show_all(fields, protocol, replies)?,
                None => {}
            }
        }
        Some(0)
    }))
}

fn scan_paths(
    key: &[u8],
    cursor: &[u8],
    words: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Outcome<Option<()>> {
    let [prefix, count] = read_options([&["PREFIX"], &["COUNT"]], words)?;
    let last = read_path_cursor(cursor)?;
    let prefix = prefix.map_or(&b""[..], |given| &given.0[1]);
    let count = number_or(count, DEFAULT_COUNT);
    let last = last.as_deref();
    let is_valid = last.is_none_or(|last| last.starts_with(prefix));
    is_valid.then_some(()).ok_or(OTHER_PREFIX)?;
    let start = last.map_or(Included(prefix), Excluded);
    Ok(use_paths(key, false, held, replies, |paths, replies| {
        let paths = paths.paths.range::<[u8], _>((start, Unbounded));
        let paths = paths.map(|(path, _)| path);
        let mut paths = paths.take_while(|path| path.starts_with(prefix)).peekable();
        let mut found = Found::default();
        let mut last = &Key::default();
        for path in paths.by_ref().take(count) {
            found.add(path)?;
            last = path;
        }
        let mut cursor = b"0".to_vec();
        if paths.peek().is_some() {
            cursor = b"1:".to_vec();
            for byte in last {
                write!(cursor, "{byte:02x}").ok()?;
            }
        }
        found.write(&cursor, replies)?;
        Some(0)
    }))
}

fn scan_fields(
    key: &[u8],
    path: &[u8],
    words: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Outcome<Option<()>> {
    let cursor = read_cursor(&words[0])?;
    let [pattern, count] = read_options([&["MATCH"], &["COUNT"]], &words[1..])?;
    let count = number_or(count, DEFAULT_COUNT);
    Ok(use_paths(key, false, held, replies, |paths, replies| {
        let mut found = Found::default();
        let fields = paths.paths.get(path);
        let next = fields.map_or(Some(0), |fields| {
            fields.walk(cursor, count.min(MOST_IN_LOCK), |name, value| {
                if pattern.is_none_or(|given| matches(&given.0[1], name)) {
                    found.add(name)?;
                    found.add(value)?;
                }
                Some(())
            })
        })?;
        found.write(next.to_string().as_bytes(), replies)?;
        Some(0)
    }))
}

fn delete(
    name: &[u8],
    key: &[u8],
    path: &[u8],
    words: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Outcome<Option<()>> {
    let deletes_fields = name == b"PHDEL" && !words.is_empty();
    let mut with_longer = None;
    if !deletes_fields {
        [with_longer] = read_options([&["WITHSUBPATHS"]], words)?;
    }
    let mut removed = Vec::new();
    let mut removed_fields = Vec::new();
    Ok(use_paths(key, false, held, replies, |paths, replies| {
        if deletes_fields {
            removed_fields.extend(paths.remove_fields(path, words).unwrap_or_default());
        } else if with_longer.is_some() {
            let found: Vec<_> = paths.starting_with(path).cloned().collect();
            removed.extend(found.iter().filter_map(|path| paths.remove(path)));
        } else {
            removed.extend(paths.remove(path));
        }
        let count = removed.len() + removed_fields.len();
        write!(replies, ":{count}\r\n").ok()?;
        Some(count)
    }))
}

fn answer(
    name: &[u8],
    key: &[u8],
    words: &mut [Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Outcome<Option<()>> {
    Ok(match (name, &mut *words) {
        (b"PHSET" | b"PHMSET", _) => set(name, key, words, protocol, held, replies)?,
        (b"PHMGET", _) => {
            let groups = read_groups(words, 1)?;
            use_paths(key, false, held, replies, |paths, replies| {
                write!(replies, "*{}\r\n", words.len() - groups.len() * 3).ok()?;
                for group in &groups {
                    let (path, words) = words[group.clone()].split_first()?;
                    show_some(paths.paths.get(path), &words[2..], protocol, replies)?;
                }
                Some(0)
            })
        }
        (b"PHGET", [path, names @ ..]) => use_paths(key, false, held, replies, |paths, replies| {
            write!(replies, "*{}\r\n", names.len()).ok()?;
            show_some(paths.paths.get(path), names, protocol, replies)?;
            Some(0)
        }),
        (b"PHGETALL", [path]) => use_paths(key, false, held, replies, |paths, replies| {
            let none = Hash::default();
            show_all(paths.paths.get(path).unwrap_or(&none), protocol, replies)?;
            Some(0)
        }),
        (b"PHPATHEXISTS", [path]) => use_paths(key, false, held, replies, |paths, replies| {
            let found = i32::from(paths.paths.contains_key(path));
            write!(replies, ":{found}\r\n").ok()?;
            Some(0)
        }),
        (b"PHDEL" | b"PHPATHDEL", [path, words @ ..]) => {
            delete(name, key, path, words, held, replies)?
        }
        (b"PHPREFIXES", [query, words @ ..]) => {
            show_prefixes(key, query, words, protocol, held, replies)?
        }
        (b"PHSCAN", [path, words @ ..]) => scan_fields(key, path, words, held, replies)?,
        (b"PHPATHSCAN", [cursor, words @ ..]) => scan_paths(key, cursor, words, held, replies)?,
        _ => {
            let [prefix] = read_options([&["PREFIX"]], words)?;
            use_paths(key, false, held, replies, |paths, replies| {
                let count = prefix.map_or(paths.len(), |given| {
                    paths.starting_with(&given.0[1]).count()
                });
                write!(replies, ":{count}\r\n").ok()?;
                Some(0)
            })
        }
    })
}

pub fn run(
    name: &[u8],
    key: &[u8],
    words: &mut [Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match answer(name, key, words, protocol, held, replies) {
        Ok(done) => return done,
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}
