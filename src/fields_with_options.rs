use crate::counts::{self, EXPIRED_FIELDS};
use crate::field_expiry::is_past;
use crate::hashes::{WRONG_COUNT, read_fields};
use crate::importing::removal_time;
use crate::strings::read_end;
use crate::strings_with_options::{CONDITIONS, choose};
use crate::{
    Group, Hash, Key, Locks, NEVER, NOT_A_NUMBER, Outcome, WRONG_TYPE, bulk, change_group_at,
    events, missing, parse_number, replicas::field_time, write_integer,
};

type Expiry = Result<Option<i64>, String>;

struct NewFields<'a> {
    pairs: &'a mut [[Key; 2]],
    key_exists: Option<bool>,
    fields_exist: Option<bool>,
    expiry: Expiry,
}

impl NewFields<'_> {
    fn check(&self, hash: &Hash, now: i64) -> Result<bool, String> {
        let exists = hash.len() > 0;
        if self.key_exists.is_some_and(|wanted| wanted != exists) {
            return Ok(false);
        }
        self.expiry.clone()?;
        let mut fields = self.pairs.iter().map(|[field, _]| hash.get_at(field, now));
        Ok(self
            .fields_exist
            .is_none_or(|wanted| fields.all(|value| value.is_some() == wanted)))
    }

    fn write(&mut self, hash: &mut Hash, now: i64) -> Vec<Key> {
        let expiry = new_expiry(&self.expiry);
        let mut replaced = Vec::new();
        hash.reserve(self.pairs.as_flattened());
        for pair in self.pairs.iter_mut() {
            replaced.extend(hash.set(pair, expiry, now).1);
        }
        replaced
    }

    fn remove(&self, hash: &mut Hash) -> Vec<Key> {
        let fields = self.pairs.iter();
        fields
            .filter_map(|[field, _]| hash.remove(field, NEVER))
            .collect()
    }
}

fn new_expiry(expiry: &Expiry) -> Option<i64> {
    expiry.as_ref().ok().copied().flatten()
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
        Some((name, word)) => read_end(name, word, 0, "hgetex").map(Some),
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
            Some((name, word)) => read_end(name, word, 0, "hsetex").map(Some),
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
    let now = field_time();
    let removal_time = removal_time(crate::now());
    let removes = after.is_some_and(|after| is_past(after, removal_time));
    let start = replies.len();
    write_integer(b'*', fields.len() as i64, replies);
    let mut removed = Vec::new();
    let changed = change_group_at(key, None, Some(now), held, |group, _| {
        let Group::Hash(hash) = group else {
            return Err(WRONG_TYPE);
        };
        let mut changes = 0;
        for field in fields {
            let position = hash.find_unexpired(field, now);
            match position {
                Some(position) => bulk(hash.value(position), replies).unwrap_or_default(),
                None => missing(protocol, replies),
            }
            if let (Some(position), Some(after)) = (position, after) {
                if removes {
                    counts::add(EXPIRED_FIELDS, 1);
                    events::add("hexpired");
                    removed.push(hash.remove_at(position));
                } else {
                    changes += usize::from(hash.expiry(position).max(after) != NEVER);
                    hash.expire(position, after);
                }
            }
        }
        Ok(((), changes))
    })?;
    if changed == Ok(None) {
        fields.iter().for_each(|_| missing(protocol, replies));
    }
    if let Err(error) = changed.map_err(String::from).and(expiry) {
        replies.truncate(start);
        replies.extend(error.into_bytes());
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
    let removal_time = removal_time(crate::now());
    let removes = new_expiry(&new.expiry).is_some_and(|expiry| is_past(expiry, removal_time));
    let needs_key = [new.key_exists, new.fields_exist].contains(&Some(true));
    let creates = new.expiry.is_ok() && !removes && !needs_key;
    let create = creates.then_some((|| Group::Hash(Hash::default())) as fn() -> Group);
    let mut replaced = Vec::new();
    let changed = change_group_at(key, create, None, held, |group, now| {
        let Group::Hash(hash) = group else {
            return Err(WRONG_TYPE);
        };
        let is_set = new.check(hash, now);
        let writes = is_set == Ok(true) && !removes;
        if writes {
            replaced = new.write(hash, now);
        } else if is_set == Ok(true) {
            events::add("hexpired");
            replaced = new.remove(hash);
        }
        Ok((is_set, usize::from(writes) * new.pairs.len()))
    })?;
    if removes && changed == Ok(Some(Ok(true))) {
        events::note_told(held.database, key);
    }
    let is_set = match changed {
        Ok(is_set) => is_set.unwrap_or_else(|| new.check(&Hash::default(), NEVER)),
        Err(error) => Err(error.into()),
    };
    let ended = usize::from(removes && is_set == Ok(true)) * new.pairs.len();
    counts::add(EXPIRED_FIELDS, ended as u64);
    match is_set {
        Ok(is_set) => write_integer(b':', is_set.into(), replies),
        Err(error) => replies.extend(error.into_bytes()),
    }
    Some(())
}
