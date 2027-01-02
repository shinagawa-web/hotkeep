use std::io::Write;

use crate::commands::Shards;
use crate::counts;
use crate::numbers::Entry;
use crate::sets::check_length;
use crate::slots::may_leave_slot;
use crate::sorted_set::{read_score, skip_spaces};
use crate::whole::Shown;
use crate::{
    Group, Key, List, Locks, NEVER, NOT_A_NUMBER, OUT_OF_MEMORY, Outcome, SHARDS, SYNTAX_ERROR,
    Value, View, WRONG_TYPE, bulk, cluster, find_shard, hash_key, keys, lock_shard, missing, order,
    parse_number, shard_count,
};

const NOT_A_SCORE: &str = "-ERR One or more scores can't be converted into double\r\n";

const BY_REFUSED: &str = "-ERR BY option of SORT denied in Cluster mode when keys formed by the \
    pattern may be in different slots.\r\n";
const GET_REFUSED: &str = "-ERR GET option of SORT denied in Cluster mode when keys formed by the \
    pattern may be in different slots.\r\n";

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

fn check_slot(pattern: &[u8], key: &[u8], refused: &'static str) -> Outcome<()> {
    let is_refused = cluster::is_on() && may_leave_slot(pattern, key);
    (!is_refused).then_some(()).ok_or(refused)
}

fn read_options<'a>(command: &[u8], key: &[u8], words: &'a [Key]) -> Outcome<Options<'a>> {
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
                if pattern.contains(&b'*') {
                    check_slot(pattern, key, BY_REFUSED)?;
                } else {
                    options.keeps_order = true;
                }
                options.by = Some(pattern);
                after
            }
            (b"GET", [pattern, after @ ..]) => {
                if **pattern != *b"#" {
                    check_slot(pattern, key, GET_REFUSED)?;
                }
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

pub fn reads_other_keys(command: &[u8], key: &[u8], words: &[Key]) -> bool {
    read_options(command, key, words).is_ok_and(|options| options.reads_other_keys())
}

impl Options<'_> {
    fn reads_other_keys(&self) -> bool {
        let by = self.by.map(|pattern| &**pattern);
        let mut patterns = self.patterns.iter().copied().chain(by);
        !cluster::is_on() && patterns.any(|pattern| pattern.contains(&b'*'))
    }

    fn shards(&self, key: &[u8]) -> Shards {
        if self.reads_other_keys() {
            return Shards::All;
        }
        let target = self.target.map(|target| &**target);
        Shards::of([key].into_iter().chain(target))
    }

    fn lock(&self, key: &[u8], held: &mut Locks) -> Option<()> {
        if !self.reads_other_keys() || !held.is_free() {
            return keys::lock(self.shards(key).list().into_iter(), held);
        }
        let own = [key].into_iter().chain(self.target.map(|target| &**target));
        let mut shards: Vec<_> = own.map(|key| find_shard(hash_key(key))).collect();
        let first = held.database * SHARDS;
        while !shards.iter().all(|shard| held.tables.has(first + shard)) {
            held.finish();
            keys::lock(shards.iter().copied(), held)?;
            shards.extend(self.find_used(key, held));
        }
        Some(())
    }

    fn find_used(&self, key: &[u8], held: &Locks) -> Vec<usize> {
        let hash = hash_key(key);
        let shown = Shown::new();
        let item = held[&find_shard(hash)].get(hash, key);
        let group = item.and_then(|item| item.value().group().ok());
        let elements = group.and_then(|group| list_elements(group, &shown).ok());
        let elements = elements.unwrap_or_default();
        let patterns = self.by.map(|pattern| &**pattern);
        let patterns: Vec<_> = patterns.into_iter().chain(self.patterns.clone()).collect();
        if elements.len() * patterns.len() > shard_count() / 4 {
            return (0..shard_count()).collect();
        }
        let pairs = elements
            .iter()
            .flat_map(|element| patterns.iter().map(move |pattern| (pattern, element)));
        let used = pairs.filter_map(|(pattern, element)| find_key(pattern, element));
        used.map(|(key, _)| find_shard(hash_key(&key))).collect()
    }

    fn select<'a>(&self, key: &[u8], shown: &'a Shown, held: &'a Locks) -> Outcome<Vec<&'a [u8]>> {
        let hash = hash_key(key);
        let Some(item) = counts::found(held[&find_shard(hash)].get(hash, key)) else {
            return Ok(Vec::new());
        };
        let group = item.value().group()?;
        let mut elements = list_elements(group, shown)?;
        let has_order = !self.keeps_order || !matches!(group, Group::Set(_));
        let is_repeatable = self.target.is_some() || held.in_script;
        if !has_order && is_repeatable {
            elements.sort_unstable();
        }
        if self.descending && (has_order || is_repeatable) {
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
            let is_whole = self.target.is_some();
            if !is_whole && !order::is_by_bytes() {
                let texts = elements.iter().map(|element| {
                    let text = find_value(pattern, element, held);
                    text.map(before_zero)
                });
                let places = order::sort(&texts.collect::<Vec<_>>()).or(Err(OUT_OF_MEMORY))?;
                *elements = places.into_iter().map(|place| elements[place]).collect();
                return Ok(());
            }
            elements.sort_by_cached_key(|element| {
                let text = find_value(pattern, element, held)?;
                Some(if is_whole { text } else { before_zero(text) })
            });
            return Ok(());
        }
        let scored = elements.iter().map(|element| {
            let text = find_value(pattern, element, held).unwrap_or(b"0");
            let score = read_score(skip_spaces(before_zero(text))).ok_or(NOT_A_SCORE)?;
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

fn before_zero(text: &[u8]) -> &[u8] {
    let end = text.iter().position(|byte| *byte == 0);
    &text[..end.unwrap_or(text.len())]
}

fn list_elements<'a>(group: &'a Group, shown: &'a Shown) -> Outcome<Vec<&'a [u8]>> {
    Ok(match group {
        Group::List(list) => {
            let digits = || list.values().filter_map(Entry::digits).collect();
            let mut digits = shown.get_or_init(digits).iter();
            let texts = list.values().filter_map(|value| match value {
                Entry::Text(text) => Some(text),
                Entry::Number(_) => digits.next().map(|digits| &**digits),
            });
            texts.collect()
        }
        Group::Set(set) => set.names(shown).collect(),
        Group::SortedSet(set) => set.in_order().map(|(name, _)| name).collect(),
        Group::Hash(_) | Group::Paths(_) | Group::Stream(_) => return Err(WRONG_TYPE),
    })
}

fn find_key<'a>(pattern: &'a [u8], element: &[u8]) -> Option<(Vec<u8>, Option<&'a [u8]>)> {
    let star = pattern.iter().position(|byte| *byte == b'*')?;
    let (before, after) = (&pattern[..star], &pattern[star + 1..]);
    let arrow = after.windows(2).position(|pair| pair == b"->");
    let arrow = arrow.filter(|arrow| arrow + 2 < after.len());
    let end = arrow.unwrap_or(after.len());
    let key = [before, element, &after[..end]].concat();
    Some((key, arrow.map(|arrow| &after[arrow + 2..])))
}

fn find_value<'a>(pattern: &[u8], element: &'a [u8], held: &'a Locks) -> Option<&'a [u8]> {
    if pattern == b"#" {
        return Some(element);
    }
    let (key, field) = find_key(pattern, element)?;
    let hash = hash_key(&key);
    match (
        counts::found(held[&find_shard(hash)].get(hash, &key))?.value(),
        field,
    ) {
        (View::Text(text), None) => Some(text),
        (View::Group(Group::Hash(fields)), Some(field)) => fields.get(field),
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
    let mut options = match read_options(command, key, words) {
        Ok(options) => options,
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    options.lock(key, held)?;
    let shown = Shown::new();
    let elements = match options.select(key, &shown, held) {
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
        table.remove_replaced(hash, target)
    } else {
        let mut list = List::default();
        list.push(&mut values, false);
        let value = Value::Group(Box::new(Group::List(list)));
        table.count_changes(count as i64 - 1);
        table.insert(hash, target.clone(), value, NEVER)
    };
    drop(table);
    held.let_go();
    drop(replaced);
    write!(replies, ":{count}\r\n").ok()
}
