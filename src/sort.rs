use std::io::Write;

use crate::sets::check_length;
use crate::sorted_set::read_score;
use crate::{
    Group, Key, List, Locks, NEVER, NOT_A_NUMBER, Outcome, SHARDS, SYNTAX_ERROR, Value, WRONG_TYPE,
    bulk, find_shard, hash_key, keys, lock_shard, missing, parse_number,
};

const NOT_A_SCORE: &str = "-ERR One or more scores can't be converted into double\r\n";

struct Options<'a> {
    by: Option<&'a Key>,
    keeps_order: bool,
    descending: bool,
    alpha: bool,
    start: usize,
    count: usize,
    patterns: Vec<&'a [u8]>,
    target: Option<&'a Key>,
}

fn read_options<'a>(command: &[u8], words: &'a [Key]) -> Outcome<Options<'a>> {
    let mut options = Options {
        by: None,
        keeps_order: false,
        descending: false,
        alpha: false,
        start: 0,
        count: usize::MAX,
        patterns: Vec::new(),
        target: None,
    };
    let mut rest = words;
    while let [word, after @ ..] = rest {
        rest = match (word.to_ascii_uppercase().as_slice(), after) {
            (b"ASC", _) => {
                options.descending = false;
                after
            }
            (b"DESC", _) => {
                options.descending = true;
                after
            }
            (b"ALPHA", _) => {
                options.alpha = true;
                after
            }
            (b"LIMIT", [start, count, after @ ..]) => {
                let start = parse_number(start, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
                let count = parse_number(count, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
                options.start = start.max(0) as usize;
                options.count = usize::try_from(count).unwrap_or(usize::MAX);
                after
            }
            (b"BY", [pattern, after @ ..]) => {
                options.keeps_order |= !pattern.contains(&b'*');
                options.by = Some(pattern);
                after
            }
            (b"GET", [pattern, after @ ..]) => {
                options.patterns.push(pattern);
                after
            }
            (b"STORE", [target, after @ ..]) if command == b"SORT" => {
                options.target = Some(target);
                after
            }
            _ => return Err(SYNTAX_ERROR),
        };
    }
    Ok(options)
}

pub fn find_shards(command: &[u8], key: &[u8], words: &[Key]) -> Vec<usize> {
    read_options(command, words).map_or(Vec::new(), |options| options.shards(key))
}

impl Options<'_> {
    fn shards(&self, key: &[u8]) -> Vec<usize> {
        let by = self.by.map(|pattern| &**pattern);
        let mut patterns = self.patterns.iter().copied().chain(by);
        if patterns.any(|pattern| pattern.contains(&b'*')) {
            return (0..SHARDS).collect();
        }
        let target = self.target.map(|target| &**target);
        let keys = [key].into_iter().chain(target);
        keys.map(|key| find_shard(hash_key(key))).collect()
    }

    fn select<'a>(&self, key: &[u8], held: &'a Locks) -> Outcome<Vec<&'a [u8]>> {
        let hash = hash_key(key);
        let Some(item) = held[&find_shard(hash)].get(hash, key) else {
            return Ok(Vec::new());
        };
        let group = item.value.group()?;
        let mut elements: Vec<&[u8]> = match group {
            Group::List(List::Small(packed)) => packed.entries(0).collect(),
            Group::List(List::Large(large)) => large.values.iter().map(|value| &**value).collect(),
            Group::Set(set) => set.names().collect(),
            Group::SortedSet(set) => set.in_order().map(|(name, _)| name).collect(),
            Group::Hash(_) => return Err(WRONG_TYPE),
        };
        let has_order = !self.keeps_order || !matches!(group, Group::Set(_));
        if !has_order && self.target.is_some() {
            elements.sort_unstable();
        }
        if self.descending && (has_order || self.target.is_some()) {
            elements.reverse();
        }
        if !self.keeps_order {
            self.sort(&mut elements, held)?;
            if self.descending {
                elements.reverse();
            }
        }
        let selected = elements.into_iter().skip(self.start).take(self.count);
        Ok(selected.collect())
    }

    fn sort<'a>(&self, elements: &mut Vec<&'a [u8]>, held: &'a Locks) -> Outcome<()> {
        let pattern = self.by.map_or(b"#".as_slice(), |pattern| pattern);
        if self.alpha {
            elements.sort_by_cached_key(|element| find_value(pattern, element, held));
            return Ok(());
        }
        let scored = elements.iter().map(|element| {
            let text = find_value(pattern, element, held).unwrap_or(b"0");
            let score = read_score(text.trim_ascii_start()).ok_or(NOT_A_SCORE)?;
            Ok((score + 0.0, *element))
        });
        let mut scored = scored.collect::<Outcome<Vec<_>>>()?;
        scored.sort_unstable_by(|(first, one), (second, other)| {
            first.total_cmp(second).then_with(|| one.cmp(other))
        });
        *elements = scored.into_iter().map(|(_, element)| element).collect();
        Ok(())
    }
}

fn find_value<'a>(pattern: &[u8], element: &'a [u8], held: &'a Locks) -> Option<&'a [u8]> {
    if pattern == b"#" {
        return Some(element);
    }
    let star = pattern.iter().position(|byte| *byte == b'*')?;
    let (before, after) = (&pattern[..star], &pattern[star + 1..]);
    let arrow = after.windows(2).position(|pair| pair == b"->");
    let arrow = arrow.filter(|arrow| arrow + 2 < after.len());
    let end = arrow.unwrap_or(after.len());
    let key = [before, element, &after[..end]].concat();
    let hash = hash_key(&key);
    match (&held[&find_shard(hash)].get(hash, &key)?.value, arrow) {
        (Value::Text(text), None) => Some(text),
        (Value::Group(group), Some(arrow)) if let Group::Hash(fields) = &**group => {
            fields.get_unexpired(&after[arrow + 2..])
        }
        _ => None,
    }
}

pub fn run(
    command: &[u8],
    key: &[u8],
    words: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let mut options = match read_options(command, words) {
        Ok(options) => options,
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    let is_alone = held.is_empty();
    keys::lock(options.shards(key).into_iter(), held)?;
    let elements = match options.select(key, held) {
        Ok(elements) => elements,
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    let without_limit = i64::from(options.patterns.is_empty());
    if options.patterns.is_empty() {
        options.patterns.push(b"#");
    }
    let start = replies.len();
    let count = elements.len() * options.patterns.len();
    let mut values = Vec::new();
    write!(replies, "*{count}\r\n").ok()?;
    for element in elements {
        for pattern in &options.patterns {
            let value = find_value(pattern, element, held);
            match value {
                Some(value) => bulk(value, replies)?,
                None => missing(protocol, replies),
            }
            if options.target.is_some() {
                values.push(Key::from(value.unwrap_or_default()));
            }
            check_length(without_limit, start, replies)?;
        }
    }
    let Some(target) = options.target else {
        return Some(());
    };
    replies.truncate(start);
    let hash = hash_key(target);
    let mut table = lock_shard(hash, held)?;
    let replaced = if count == 0 {
        table.remove(hash, target)
    } else {
        let mut list = List::default();
        list.push(&mut values, false);
        let value = Value::Group(Box::new(Group::List(list)));
        table.insert(hash, target.clone(), value, NEVER)
    };
    drop(table);
    if is_alone {
        held.clear();
    }
    drop(replaced);
    write!(replies, ":{count}\r\n").ok()
}
