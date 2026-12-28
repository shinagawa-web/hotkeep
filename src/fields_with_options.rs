use std::io::Write;

use crate::hashes::{WRONG_COUNT, read_fields};
use crate::strings::read_end;
use crate::strings_with_options::{CONDITIONS, choose};
use crate::{
    Group, Hash, Key, Locks, NEVER, NOT_A_NUMBER, Outcome, WRONG_TYPE, bulk, change_group, missing,
    now, parse_number,
};

type Expiry = Result<Option<i64>, String>;

struct NewFields<'a> {
    pairs: &'a mut [[Key; 2]],
    key_exists: Option<bool>,
    fields_exist: Option<bool>,
    expiry: Expiry,
}

impl NewFields<'_> {
    fn check(&self, hash: &Hash) -> Result<bool, String> {
        let exists = hash.len() > 0;
        if self.key_exists.is_some_and(|wanted| wanted != exists) {
            return Ok(false);
        }
        self.expiry.clone()?;
        let mut fields = self.pairs.iter().map(|[field, _]| hash.get(field));
        Ok(self
            .fields_exist
            .is_none_or(|wanted| fields.all(|value| value.is_some() == wanted)))
    }

    fn write(&mut self, hash: &mut Hash) -> Vec<Key> {
        let expiry = new_expiry(&self.expiry);
        let mut replaced = Vec::new();
        hash.reserve(self.pairs.as_flattened());
        for pair in self.pairs.iter_mut() {
            hash.remove_if_expired(&pair[0]);
            if let Some(expiry) = expiry {
                set_expiry(hash, &pair[0], expiry);
            }
            replaced.extend(hash.insert(pair));
        }
        replaced
    }

    fn remove(&self, hash: &mut Hash) -> Vec<Key> {
        let fields = self.pairs.iter();
        fields.filter_map(|[field, _]| hash.remove(field)).collect()
    }
}

fn new_expiry(expiry: &Expiry) -> Option<i64> {
    expiry.as_ref().ok().copied().flatten()
}

fn is_past(expiry: Option<i64>, now: i64) -> bool {
    expiry.is_some_and(|expiry| expiry != NEVER && expiry <= now)
}

fn set_expiry(hash: &mut Hash, field: &[u8], expiry: i64) {
    if expiry == NEVER {
        hash.forget_expiry(field);
    } else {
        hash.expire(field, expiry);
    }
}

fn split(words: &mut [Key]) -> Outcome<(&mut [Key], &mut [Key])> {
    let mut places = words[..words.len() - 1].iter();
    let place = places.position(|word| word.eq_ignore_ascii_case(b"FIELDS"));
    Ok(words.split_at_mut(place.ok_or(WRONG_COUNT)?))
}

fn read_get(words: &mut [Key]) -> Outcome<(&[Key], Expiry)> {
    let (options, fields) = split(words)?;
    let times: &[&[u8]] = &[b"EX", b"PX", b"EXAT", b"PXAT", b"PERSIST"];
    let [time] = choose(options, [times], true)?;
    let fields = read_fields(fields)?;
    let expiry = match time {
        Some((name, _)) if name == b"PERSIST" => Ok(Some(NEVER)),
        Some((name, word)) => read_end(&name, word, 0, "hgetex").map(Some),
        None => Ok(None),
    };
    Ok((fields, expiry))
}

fn read_set(words: &mut [Key]) -> Outcome<NewFields<'_>> {
    let (options, fields) = split(words)?;
    let times: &[&[u8]] = &[b"EX", b"PX", b"EXAT", b"PXAT", b"KEEPTTL"];
    let groups = [CONDITIONS, &[b"FNX", b"FXX"], times];
    let [key, field, time] = choose(options, groups, true)?;
    let count = parse_number(&fields[1], i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
    let (pairs, rest) = fields[2..].as_chunks_mut();
    if pairs.is_empty() || !rest.is_empty() || count != pairs.len() as i64 {
        return Err(WRONG_COUNT);
    }
    Ok(NewFields {
        pairs,
        key_exists: key.map(|(name, _)| name == b"XX"),
        fields_exist: field.map(|(name, _)| name == b"FXX"),
        expiry: match time {
            Some((name, _)) if name == b"KEEPTTL" => Ok(None),
            Some((name, word)) => read_end(&name, word, 0, "hsetex").map(Some),
            None => Ok(Some(NEVER)),
        },
    })
}

pub fn get(
    key: &[u8],
    words: &mut [Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let (fields, expiry) = match read_get(words) {
        Ok(read) => read,
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    let after = new_expiry(&expiry);
    let removes = is_past(after, now());
    let mut values = Vec::new();
    let mut removed = Vec::new();
    let changed = change_group(key, None, held, |group| {
        let Group::Hash(hash) = group else {
            return Err(WRONG_TYPE);
        };
        let mut is_changed = false;
        for field in fields {
            values.push(hash.get(field).map(Key::from));
            if removes {
                removed.extend(hash.remove(field));
            } else if let (Some(before), Some(after)) = (hash.expiry(field), after) {
                is_changed |= before.max(after) != NEVER;
                set_expiry(hash, field, after);
            }
        }
        Ok(((), is_changed))
    })?;
    if let Err(error) = changed.map_err(String::from).and(expiry) {
        replies.extend(error.into_bytes());
        return Some(());
    }
    values.resize(fields.len(), None);
    write!(replies, "*{}\r\n", values.len()).ok()?;
    for value in values {
        match value {
            Some(value) => bulk(&value, replies)?,
            None => missing(protocol, replies),
        }
    }
    Some(())
}

pub fn set(key: &[u8], words: &mut [Key], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let mut new = match read_set(words) {
        Ok(new) => new,
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    let removes = is_past(new_expiry(&new.expiry), now());
    let needs_key = [new.key_exists, new.fields_exist].contains(&Some(true));
    let creates = new.expiry.is_ok() && !removes && !needs_key;
    let create = creates.then_some((|| Group::Hash(Hash::default())) as fn() -> Group);
    let mut replaced = Vec::new();
    let changed = change_group(key, create, held, |group| {
        let Group::Hash(hash) = group else {
            return Err(WRONG_TYPE);
        };
        let is_set = new.check(hash);
        let writes = is_set == Ok(true) && !removes;
        if writes {
            replaced = new.write(hash);
        } else if is_set == Ok(true) {
            replaced = new.remove(hash);
        }
        Ok((is_set, writes))
    })?;
    let is_set = match changed {
        Ok(is_set) => is_set.unwrap_or_else(|| new.check(&Hash::default())),
        Err(error) => Err(error.into()),
    };
    match is_set {
        Ok(is_set) => write!(replies, ":{}\r\n", i32::from(is_set)).ok()?,
        Err(error) => replies.extend(error.into_bytes()),
    }
    Some(())
}
