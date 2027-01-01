use crate::valkey_format::{add_up_after, read_array, read_length, read_text, read_value_of};
use crate::{Key, LENGTH_LIMIT, NEVER, Result, Value};
use Part::{Bytes, Each, Length, Text};

const FREQUENCY: u8 = 0xf9;
const IDLE: u8 = 0xf8;
const LIBRARY: u8 = 0xf5;
const NOTE: u8 = 0xfa;
const COUNTS: u8 = 0xfb;
const END_IN_MILLISECONDS: u8 = 0xfc;
const END_IN_SECONDS: u8 = 0xfd;
const DATABASE: u8 = 0xfe;
const LAST: u8 = 0xff;
const SUM_LENGTH: usize = 8;
const KEPT_ROOM: usize = 1024 * 1024;

const START: &[Part] = &[Bytes(9)];
const STREAM: &[Part] = &[
    Text,
    Each(&[Text, Text]),
    Length,
    Length,
    Length,
    Length,
    Length,
    Length,
    Length,
    Length,
    Each(STREAM_GROUP),
];
const STREAM_GROUP: &[Part] = &[
    Text,
    Length,
    Length,
    Length,
    Each(&[Bytes(16), Bytes(8), Length]),
    Each(&[Text, Bytes(8), Bytes(8), Each(&[Bytes(16)])]),
];

enum Part {
    Text,
    Length,
    Bytes(usize),
    Each(&'static [Part]),
}

pub enum Found {
    Start(u16),
    Note([Key; 2]),
    Library(Key),
    Database(u64),
    Counts([u64; 2]),
    Entry(Entry),
    End,
}

pub struct Entry {
    pub database: u64,
    pub key: Key,
    pub value: Value,
    pub expiry: i64,
    pub idle: Option<u64>,
    pub frequency: Option<u8>,
}

pub struct FileReader {
    bytes: Vec<u8>,
    start: usize,
    walk: Walk,
    known: Known,
}

struct Walk {
    place: usize,
    open: Vec<Round>,
}

struct Round {
    left: u64,
    parts: &'static [Part],
    next: usize,
}

#[derive(Default)]
struct Known {
    is_started: bool,
    is_ended: bool,
    sum: u64,
    database: u64,
    expiry: Option<i64>,
    idle: Option<u64>,
    frequency: Option<u8>,
}

impl FileReader {
    pub fn new() -> FileReader {
        FileReader {
            bytes: Vec::new(),
            start: 0,
            walk: Walk {
                place: 0,
                open: vec![Round::new(1, START)],
            },
            known: Known::default(),
        }
    }

    pub fn add(&mut self, slice: &[u8]) {
        self.bytes.drain(..self.start);
        self.start = 0;
        let needed = self.bytes.len() + slice.len();
        if self.bytes.capacity() > KEPT_ROOM.max(needed * 4) {
            self.bytes.shrink_to(needed);
        }
        self.bytes.extend_from_slice(slice);
    }

    pub fn next(&mut self) -> Result<Option<Found>> {
        while !self.known.is_ended {
            let bytes = &self.bytes[self.start..];
            if !self.walk.reach_end(bytes, self.known.is_started)? {
                return Ok(None);
            }
            let content = &bytes[..self.walk.place];
            self.start += self.walk.place;
            self.walk.place = 0;
            let found = self.known.read(content)?;
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }

    pub fn into_rest(mut self) -> Vec<u8> {
        self.bytes.drain(..self.start);
        self.bytes
    }
}

impl Round {
    fn new(left: u64, parts: &'static [Part]) -> Round {
        Round {
            left,
            parts,
            next: 0,
        }
    }
}

impl Walk {
    fn reach_end(&mut self, bytes: &[u8], is_started: bool) -> Result<bool> {
        if is_started && self.place == 0 {
            let Some(mark) = bytes.first() else {
                return Ok(false);
            };
            self.open.push(Round::new(1, find_parts(*mark)?));
            self.place = 1;
        }
        while let Some(round) = self.open.last_mut() {
            if round.next == round.parts.len() {
                round.next = 0;
                round.left -= 1;
            }
            if round.left == 0 {
                self.open.pop();
                continue;
            }
            let part = &round.parts[round.next];
            let Some((size, count)) = measure(part, &bytes[self.place..])? else {
                return Ok(false);
            };
            round.next += 1;
            self.place += size;
            if let Each(parts) = part {
                self.open.push(Round::new(count, parts));
            }
        }
        Ok(true)
    }
}

fn find_parts(mark: u8) -> Result<&'static [Part]> {
    Ok(match mark {
        FREQUENCY => &[Bytes(1)],
        IDLE | DATABASE => &[Length],
        LIBRARY => &[Text],
        COUNTS => &[Length, Length],
        END_IN_SECONDS => &[Bytes(4)],
        END_IN_MILLISECONDS => &[Bytes(8)],
        LAST => &[Bytes(SUM_LENGTH)],
        NOTE | 0 | 11 | 16 | 17 | 20 => &[Text, Text],
        1 | 2 => &[Text, Each(&[Text])],
        4 => &[Text, Each(&[Text, Text])],
        5 => &[Text, Each(&[Text, Bytes(8)])],
        18 => &[Text, Each(&[Length, Text])],
        21 => STREAM,
        22 => &[Text, Each(&[Text, Text, Bytes(8)])],
        _ => return Err(format!("unknown mark or type {mark} in the file").into()),
    })
}

fn measure(part: &Part, bytes: &[u8]) -> Result<Option<(usize, u64)>> {
    let mut rest = bytes;
    let (size, count) = match part {
        Bytes(size) => (*size, 0),
        Text => match measure_text(&mut rest)? {
            Some(size) => (size, 0),
            None => return Ok(None),
        },
        Length | Each(_) => match measure_length(&mut rest)? {
            Some(count) => (0, count),
            None => return Ok(None),
        },
    };
    let is_whole = size <= rest.len();
    Ok(is_whole.then_some((bytes.len() - rest.len() + size, count)))
}

fn measure_text(rest: &mut &[u8]) -> Result<Option<usize>> {
    let number_size = match rest.first() {
        Some(0xc0) => 1,
        Some(0xc1) => 2,
        Some(0xc2) => 4,
        Some(0xc3) => return measure_packed(rest),
        _ => return measure_limited(rest),
    };
    *rest = &rest[1..];
    Ok(Some(number_size))
}

fn measure_packed(rest: &mut &[u8]) -> Result<Option<usize>> {
    *rest = &rest[1..];
    let packed = measure_limited(rest)?;
    let length = measure_limited(rest)?;
    Ok(packed.filter(|_| length.is_some()))
}

fn measure_limited(rest: &mut &[u8]) -> Result<Option<usize>> {
    let length = measure_length(rest)?;
    match length.filter(|length| *length > LENGTH_LIMIT as u64) {
        Some(length) => Err(format!("a text of {length} bytes in the file is too long").into()),
        None => Ok(length.map(|length| length as usize)),
    }
}

fn measure_length(rest: &mut &[u8]) -> Result<Option<u64>> {
    match rest.first() {
        Some(first @ 0x82..) => Err(format!("bad length mark {first} in the file").into()),
        _ => Ok(read_length(rest)),
    }
}

impl Known {
    fn read(&mut self, content: &[u8]) -> Result<Option<Found>> {
        let is_last = self.is_started && content[0] == LAST;
        let summed = content.len() - if is_last { SUM_LENGTH } else { 0 };
        self.sum = add_up_after(self.sum, &content[..summed]);
        if !self.is_started {
            self.is_started = true;
            let version = read_version(content).ok_or("the file has an unknown start")?;
            return Ok(Some(Found::Start(version)));
        }
        let (mark, mut rest) = (content[0], &content[1..]);
        if is_last {
            return self.finish(rest).map(Some);
        }
        if self.keep(mark, &mut rest).is_some() {
            return Ok(None);
        }
        let found = self.read_found(mark, &mut rest);
        let found = found.filter(|_| rest.is_empty());
        let error = || format!("bad content after mark or type {mark} in the file");
        Ok(Some(found.ok_or_else(error)?))
    }

    fn finish(&mut self, mut rest: &[u8]) -> Result<Found> {
        self.is_ended = true;
        let sum = read_array(&mut rest).map(u64::from_le_bytes);
        let is_right = sum == Some(0) || sum == Some(self.sum);
        is_right
            .then_some(Found::End)
            .ok_or_else(|| "the checksum of the file is wrong".into())
    }

    fn keep(&mut self, mark: u8, rest: &mut &[u8]) -> Option<()> {
        match mark {
            END_IN_MILLISECONDS => self.expiry = Some(i64::from_le_bytes(read_array(rest)?)),
            END_IN_SECONDS => {
                let seconds = i32::from_le_bytes(read_array(rest)?);
                self.expiry = Some(i64::from(seconds) * 1000);
            }
            IDLE => self.idle = Some(read_length(rest)?),
            FREQUENCY => self.frequency = Some(u8::from_le_bytes(read_array(rest)?)),
            _ => return None,
        }
        Some(())
    }

    fn read_found(&mut self, mark: u8, rest: &mut &[u8]) -> Option<Found> {
        Some(match mark {
            NOTE => Found::Note([read_text(rest)?, read_text(rest)?]),
            LIBRARY => Found::Library(read_text(rest)?),
            COUNTS => Found::Counts([read_length(rest)?, read_length(rest)?]),
            DATABASE => {
                self.database = read_length(rest)?;
                Found::Database(self.database)
            }
            _ => Found::Entry(Entry {
                database: self.database,
                key: read_text(rest)?,
                value: read_value_of(mark, rest)?,
                expiry: self.expiry.take().unwrap_or(NEVER),
                idle: self.idle.take(),
                frequency: self.frequency.take(),
            }),
        })
    }
}

fn read_version(start: &[u8]) -> Option<u16> {
    let digits = start.strip_prefix(b"VALKEY");
    let digits = digits.or_else(|| start.strip_prefix(b"REDIS"))?;
    let version = str::from_utf8(digits).ok()?.parse().ok()?;
    let is_known = match digits.len() {
        3 => matches!(version, 80 | 81),
        _ => matches!(version, 9..=11),
    };
    is_known.then_some(version)
}
