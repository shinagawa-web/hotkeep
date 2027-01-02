use crate::Random;
use crate::dumps::DUMPS;
use support::request;

const POLYNOMIAL: u64 = 0xad93d23594c935a9_u64.reverse_bits();
const VERSION: &[u8] = b"\x51\0";
const END_LENGTH: usize = 10;
const SUM_START: u64 = 0xcbf29ce484222325;
const SUM_FACTOR: u64 = 0x9e3779b97f4a7c15;
const KEYS: usize = 64;
const KINDS: u8 = 26;
const COUNTS: [&[u8]; 12] = [
    b"\0",
    b"\x01",
    b"\x3f",
    b"\x7f\xff",
    b"\x80\x7f\xff\xff\xff",
    b"\x80\xff\xff\xff\xff",
    b"\x81\x7f\xff\xff\xff\xff\xff\xff\xff",
    b"\x81\xff\xff\xff\xff\xff\xff\xff\xff",
    b"\xff\xff\xff\xff",
    b"\xff\xff\xff\xff\xff\xff\xff\xff\x7f",
    b"\xff\xff\xff\xff\xff\xff\xff\xff\xff\x01",
    b"\0\0\0\0\0\0\xf8\x7f",
];
// The form of hotkeep's own, without the sum.
const OWN_VALUES: &[&[u8]] = &[
    b"\x01\0\x05value",
    b"\x01\x01\x03\x01a\x011\x01b",
    b"\x01\x02\x03\x01a\x011\x01b",
    b"\x01\x03\x02\x01a\x011\0\x01b\x012\x80\xc0\xd1\x8d\xb5\x74",
    b"\x01\x04\x02\x01a\0\0\0\0\0\0\xf0\x3f\x01b\0\0\0\0\0\0\x04@",
    b"\x01\x05\x02\x01a\x01\x01f\x011\x03a/b\x02\x01f\x012\x01g\x013",
    b"\x01\x06\x03\x01\x01\x01\x01a\x011\x01\x02\x01\x01b\x012\x01\x02\0\0\x02\0",
    b"\x01\x06\x02\x01\x01\x01\x01a\x011\x01\x01\0\0\x01\x01\x01g\x01\x01\x02\x01\x01c\x01\x02\x01\
      \x01\x01\0\x01\x01",
];
const LINES: &[&str] = &[
    "APPEND key a",
    "COPY key copy REPLACE",
    "DEBUG OBJECT key",
    "DUMP key",
    "GET key",
    "HGETALL key",
    "HINCRBY key a 1",
    "HPEXPIRE key 100000 FIELDS 1 a",
    "HSET key a 1 new 2",
    "LINSERT key BEFORE a b",
    "LPOP key",
    "LRANGE key 0 -1",
    "MEMORY USAGE key",
    "OBJECT ENCODING key",
    "PFADD key a b c",
    "PFCOUNT key",
    "PHMSET key a FIELDS 1 f 1",
    "PHPATHDEL key a",
    "RPUSH key a 1",
    "SADD key 1 a 70000",
    "SMEMBERS key",
    "SORT key ALPHA",
    "SREM key 1 a",
    "XADD key * a 1",
    "XAUTOCLAIM key g two 0 0",
    "XCLAIM key g two 0 1-1 2-0",
    "XDEL key 1-1 2-0",
    "XGROUP DELCONSUMER key g one",
    "XINFO GROUPS key",
    "XINFO STREAM key FULL",
    "XPENDING key g - + 10",
    "XRANGE key - +",
    "XREADGROUP GROUP g one STREAMS key >",
    "XREVRANGE key + -",
    "XTRIM key MAXLEN 1",
    "ZADD key 1 a 2 new",
    "ZPOPMIN key",
    "ZRANGE key 0 -1 WITHSCORES",
    "ZRANK key b",
];

fn add_up(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |sum, byte| {
        (0..8).fold(sum ^ u64::from(*byte), |sum, _| {
            (sum >> 1) ^ ((sum & 1) * POLYNOMIAL)
        })
    })
}

fn add_up_own(bytes: &[u8]) -> u64 {
    let (words, rest) = bytes.as_chunks();
    let words = words.iter().map(|word| u64::from_le_bytes(*word));
    let numbers = words.chain(rest.iter().map(|byte| u64::from(*byte)));
    numbers.fold(SUM_START, |sum, number| {
        (sum.rotate_left(29) ^ number).wrapping_mul(SUM_FACTOR)
    })
}

fn change(random: &mut Random, value: &mut Vec<u8>) {
    let place = random.below(value.len());
    let end = (place + random.below(10)).min(value.len());
    match random.below(8) {
        0 => value[place] = random.below(256) as u8,
        1 => value[place] ^= 1 << random.below(8),
        2 => value[place] = value[place].wrapping_add(random.pick(&[1, 255])),
        3 => value.insert(place, random.below(256) as u8),
        4 if value.len() > end - place => drop(value.drain(place..end)),
        5 => value.extend_from_within(place..end),
        6 if place > 0 => value.truncate(place),
        _ => drop(value.splice(place..end, random.pick(&COUNTS).iter().copied())),
    }
}

fn change_some(random: &mut Random, value: &mut Vec<u8>) {
    for _ in 0..random.below(5) {
        change(random, value);
    }
}

fn of_valkey(random: &mut Random) -> Vec<u8> {
    let (_, dumped) = random.pick(DUMPS);
    let mut value = dumped[..dumped.len() - END_LENGTH].to_vec();
    change_some(random, &mut value);
    if random.below(20) == 0 {
        value[0] = random.below(KINDS.into()) as u8;
    }
    value.extend(VERSION);
    let sum = add_up(&value);
    value.extend(sum.to_le_bytes());
    value
}

fn of_hotkeep(random: &mut Random) -> Vec<u8> {
    let mut value = random.pick(OWN_VALUES).to_vec();
    change_some(random, &mut value);
    let sum = add_up_own(&value);
    value.extend(sum.to_le_bytes());
    value
}

pub fn restore_and_use(random: &mut Random) -> Vec<u8> {
    let value = match random.below(3) {
        0 => of_hotkeep(random),
        _ => of_valkey(random),
    };
    let key = format!("value:{}", random.below(KEYS));
    let mut input = request(&[b"RESTORE", key.as_bytes(), b"0", &value, b"REPLACE"]);
    for _ in 0..random.below(4) {
        let line = random.pick(LINES).replace("key", &key);
        input.extend(format!("{line}\r\n").bytes());
    }
    input
}
