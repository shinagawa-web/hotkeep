use crate::{Key, Locks, Value, hash_key, lock_shard};

const BAD_CONDITION: &str =
    "-EXECABORT Transaction discarded because of: invalid check condition syntax\r\n";
const OTHER_TYPE: &str = "-EXECABORT Transaction discarded because of: \
    WRONGTYPE Operation against a key holding the wrong kind of value\r\n";

pub struct Condition<'a> {
    pub key: &'a Key,
    value: Option<&'a Key>,
    wanted: bool,
}

pub fn read(mut words: &[Key]) -> Result<Vec<Condition<'_>>, &'static str> {
    let mut conditions = Vec::new();
    while let [name, key, after @ ..] = words {
        let name = name.to_ascii_uppercase();
        let (value, rest) = match (name.as_slice(), after) {
            (b"IFEQ" | b"IFNE", [value, rest @ ..]) => (Some(value), rest),
            (b"NX" | b"XX", rest) => (None, rest),
            _ => return Err(BAD_CONDITION),
        };
        let wanted = name == b"IFEQ" || name == b"XX";
        conditions.push(Condition { key, value, wanted });
        words = rest;
    }
    words.is_empty().then_some(conditions).ok_or(BAD_CONDITION)
}

pub fn are_met(conditions: &[Condition], held: &mut Locks) -> Option<Result<bool, &'static str>> {
    for condition in conditions {
        let hash = hash_key(condition.key);
        let mut table = lock_shard(hash, held)?;
        let found = table.get(hash, condition.key).map(|item| &item.value);
        let is_met = match (condition.value, found) {
            (Some(_), Some(Value::Group(_))) => return Some(Err(OTHER_TYPE)),
            (Some(value), Some(Value::Text(text))) => text == value,
            (_, found) => found.is_some(),
        };
        drop(table.remove_past_key(hash, condition.key));
        if is_met != condition.wanted {
            return Some(Ok(false));
        }
    }
    Some(Ok(true))
}
