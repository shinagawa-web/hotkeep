use std::io::Write;
use std::mem;

use crate::commands::count_pair_words;
use crate::sorted_set::{NOT_A_FLOAT, read_score, write_score};
use crate::strings::read_end;
use crate::{
    Key, Locks, NEVER, NOT_A_NUMBER, Outcome, SYNTAX_ERROR, SetOptions, Value, WRONG_TYPE, decimal,
    hash_key, lock_all, lock_shard, parse_number,
};

const INFINITE_STEP: &str = "-ERR BYFLOAT increment cannot be Infinity\r\n";
const INFINITE_VALUE: &str = "-ERR value cannot be Infinity\r\n";
const BAD_BOUNDS: &str = "-ERR LBOUND can't be greater than UBOUND\r\n";
const STEP_TOO_LARGE: &str = "-ERR applied increment would overflow\r\n";
const NO_TIME: &str = "-ERR ENX flag requires an expiration\r\n";

pub const CONDITIONS: &[&[u8]] = &[b"NX", b"XX"];
const WITH_WORD: [&[u8]; 8] = [
    b"EX", b"PX", b"EXAT", b"PXAT", b"BYINT", b"BYFLOAT", b"LBOUND", b"UBOUND",
];

pub type Choice<'a> = Option<(Vec<u8>, &'a [u8])>;

struct AddOptions<'a> {
    numbers: Numbers<'a>,
    saturates: bool,
    condition: Option<bool>,
    expiry: Option<i64>,
    keeps_expiry: bool,
}

enum Numbers<'a> {
    Whole([i64; 3]),
    Float([Option<&'a [u8]>; 3], [f64; 3]),
}

struct Sum {
    value: String,
    change: String,
    is_set: bool,
}

pub fn choose<'a, const N: usize>(
    options: &'a [Key],
    groups: [&[&[u8]]; N],
    repeats: bool,
) -> Outcome<[Choice<'a>; N]> {
    let mut chosen = [const { None }; N];
    let mut rest = options.iter();
    while let Some(option) = rest.next() {
        let option = option.to_ascii_uppercase();
        let mut names = groups.iter();
        let group = names.position(|names| names.contains(&option.as_slice()));
        let group = group.ok_or(SYNTAX_ERROR)?;
        let word: &[u8] = if WITH_WORD.contains(&option.as_slice()) {
            rest.next().ok_or(SYNTAX_ERROR)?
        } else {
            b""
        };
        let before = chosen[group].replace((option.clone(), word));
        if before.is_some_and(|(before, _)| !repeats || before != option) {
            return Err(SYNTAX_ERROR);
        }
    }
    Ok(chosen)
}

fn read_add_options(options: &[Key]) -> Result<AddOptions<'_>, String> {
    let groups: [&[&[u8]]; 7] = [
        CONDITIONS,
        &[b"BYINT", b"BYFLOAT"],
        &[b"LBOUND"],
        &[b"UBOUND"],
        &[b"SATURATE"],
        &[b"EX", b"PX", b"EXAT", b"PXAT", b"PERSIST"],
        &[b"ENX"],
    ];
    let [condition, step, lower, upper, saturate, time, enx] = choose(options, groups, false)?;
    let removes_expiry = time.as_ref().is_some_and(|(name, _)| name == b"PERSIST");
    if removes_expiry && enx.is_some() {
        return Err(SYNTAX_ERROR.into());
    }
    let is_float = step.as_ref().is_some_and(|(name, _)| name == b"BYFLOAT");
    let words = [step, lower, upper].map(|choice| choice.map(|(_, word)| word));
    let numbers = if is_float {
        let defaults = [1.0, f64::NEG_INFINITY, f64::INFINITY];
        let kind = "a valid float";
        let [step, lower, upper] = words;
        let numbers = read_numbers([step, None, None], defaults, kind, read_score)?;
        if numbers[0].is_infinite() {
            return Err(INFINITE_STEP.into());
        }
        let numbers = read_numbers([None, lower, upper], numbers, kind, read_score)?;
        Numbers::Float(words, numbers)
    } else {
        let kind = "an integer or out of range";
        let read = |word: &[u8]| parse_number(word, i64::MIN..=i64::MAX);
        Numbers::Whole(read_numbers(words, [1, i64::MIN, i64::MAX], kind, read)?)
    };
    if enx.is_some() && time.is_none() {
        return Err(NO_TIME.into());
    }
    let expiry = match time {
        Some(_) if removes_expiry => Some(NEVER),
        Some((name, word)) => Some(read_end(&name, word, 1, "increx")?),
        None => None,
    };
    Ok(AddOptions {
        numbers,
        saturates: saturate.is_some(),
        condition: condition.map(|(name, _)| name == b"XX"),
        expiry,
        keeps_expiry: enx.is_some(),
    })
}

fn read_numbers<T: PartialOrd>(
    words: [Option<&[u8]>; 3],
    mut numbers: [T; 3],
    kind: &str,
    read: impl Fn(&[u8]) -> Option<T>,
) -> Result<[T; 3], String> {
    let names = ["Increment", "LBOUND", "UBOUND"];
    for ((number, word), name) in numbers.iter_mut().zip(words).zip(names) {
        if let Some(word) = word {
            *number = read(word).ok_or_else(|| format!("-ERR {name} is not {kind}\r\n"))?;
        }
    }
    if numbers[1] > numbers[2] {
        return Err(BAD_BOUNDS.into());
    }
    Ok(numbers)
}

fn add_whole(
    before: &[u8],
    [step, lower, upper]: [i64; 3],
    allowed: bool,
    saturates: bool,
) -> Outcome<Sum> {
    let before = parse_number(before, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
    let nearest = before.saturating_add(step).clamp(lower, upper);
    let is_set = allowed && (saturates || before.checked_add(step) == Some(nearest));
    let after = if is_set { nearest } else { before };
    let change = after.checked_sub(before).ok_or(STEP_TOO_LARGE)?;
    Ok(Sum {
        value: after.to_string(),
        change: change.to_string(),
        is_set,
    })
}

fn add_float(
    before: &[u8],
    words: [Option<&[u8]>; 3],
    [step, lower, upper]: [f64; 3],
    allowed: bool,
    saturates: bool,
) -> Outcome<Sum> {
    let number = read_score(before).ok_or(NOT_A_FLOAT)?;
    let unchanged = decimal::add(before, b"0", number).or(Err(INFINITE_VALUE))?;
    let [word, low, high] = words.map(Option::unwrap_or_default);
    let mut value = decimal::add(before, word, number + step)?;
    let sum = read_score(value.as_bytes()).ok_or(NOT_A_FLOAT)?;
    let nearest = sum.clamp(lower, upper);
    let is_set = allowed && (saturates || sum == nearest);
    if !is_set {
        return Ok(Sum {
            value: unchanged,
            change: "0".into(),
            is_set,
        });
    }
    if sum != nearest {
        let bound = if sum < lower { low } else { high };
        value = decimal::add(bound, b"0", nearest)?;
    }
    let opposite = format!("-{unchanged}").replace("--", "");
    let change = decimal::add(value.as_bytes(), opposite.as_bytes(), nearest - number)?;
    Ok(Sum {
        value,
        change,
        is_set,
    })
}

pub fn add(
    key: &mut Key,
    options: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let options = match read_add_options(options) {
        Ok(options) => options,
        Err(error) => {
            replies.extend(error.into_bytes());
            return Some(());
        }
    };
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let item = shard.get(hash, key);
    let wanted = options.condition;
    let allowed = wanted.is_none_or(|wanted| wanted == item.is_some());
    let (before, expiry) = match item.map(|item| (&item.value, item.expiry)) {
        Some((Value::Text(text), expiry)) => (&**text, expiry),
        Some((Value::Group(_), _)) => {
            replies.extend(WRONG_TYPE.as_bytes());
            return Some(());
        }
        None => (b"0".as_slice(), NEVER),
    };
    let sum = match options.numbers {
        Numbers::Whole(numbers) => add_whole(before, numbers, allowed, options.saturates),
        Numbers::Float(words, numbers) => {
            add_float(before, words, numbers, allowed, options.saturates)
        }
    };
    let sum = match sum {
        Ok(sum) => sum,
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    replies.extend(b"*2\r\n");
    for text in [&sum.value, &sum.change] {
        match options.numbers {
            Numbers::Whole(_) => write!(replies, ":{text}\r\n").ok()?,
            Numbers::Float(..) => write_score(text, protocol, replies)?,
        }
    }
    if sum.is_set {
        let keeps_expiry = options.keeps_expiry && expiry != NEVER;
        let new = options.expiry.filter(|_| !keeps_expiry);
        let value = Value::Text(sum.value.into_bytes().into());
        let replaced = shard.insert_unless_past(hash, mem::take(key), value, new.unwrap_or(expiry));
        drop(shard);
        drop(replaced);
    }
    Some(())
}

fn read_pairs<'a>(
    count: &[u8],
    words: &'a mut [Key],
) -> Result<(&'a mut [[Key; 2]], SetOptions<'static>), String> {
    let length = count_pair_words(count, words)?;
    let (pairs, options) = words.split_at_mut(length);
    let times: &[&[u8]] = &[b"EX", b"PX", b"EXAT", b"PXAT", b"KEEPTTL"];
    let [condition, time] = choose(options, [CONDITIONS, times], true)?;
    let mut options = SetOptions {
        condition: condition.map(|(name, _)| name == b"XX"),
        ..SetOptions::default()
    };
    match time {
        Some((name, _)) if name == b"KEEPTTL" => options.keeps_expiry = true,
        Some((name, word)) => options.expiry = Some(read_end(&name, word, 1, "msetex")?),
        None => {}
    }
    Ok((pairs.as_chunks_mut().0, options))
}

pub fn set_all(
    count: &[u8],
    words: &mut [Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match read_pairs(count, words) {
        Ok((pairs, options)) => {
            let is_set = set_pairs(pairs, &options, held)?;
            write!(replies, ":{}\r\n", i32::from(is_set)).ok()?;
        }
        Err(error) => replies.extend(error.into_bytes()),
    }
    Some(())
}

fn set_pairs(pairs: &mut [[Key; 2]], options: &SetOptions, held: &mut Locks) -> Option<bool> {
    lock_all(pairs.iter().map(|[key, _]| key), held)?;
    if let Some(wanted) = options.condition {
        for [key, _] in pairs.iter() {
            let hash = hash_key(key);
            if lock_shard(hash, held)?.get(hash, key).is_some() != wanted {
                return Some(false);
            }
        }
    }
    let mut replaced = Vec::new();
    for [key, value] in pairs {
        let hash = hash_key(key);
        let mut shard = lock_shard(hash, held)?;
        let mut expiry = options.expiry;
        if options.keeps_expiry {
            expiry = shard.get(hash, key).map(|item| item.expiry);
        }
        let value = Value::Text(mem::take(value));
        replaced.extend(shard.insert(hash, mem::take(key), value, expiry.unwrap_or(NEVER)));
    }
    held.let_go();
    drop(replaced);
    Some(true)
}
