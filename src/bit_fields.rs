use std::io::Write;

use Operation::{Add, Get, Set};
use Overflow::{Fail, Limit, Wrap};

use crate::strings::{change_text, read_text};
use crate::{
    Key, LENGTH_LIMIT, Locks, NOT_A_NUMBER, Outcome, SYNTAX_ERROR, Value, WRONG_TYPE, hash_key,
    lock_shard, missing, parse_number,
};

const BAD_TYPE: &str = "-ERR Invalid bitfield type. Use something like i16 u8. \
    Note that u64 is not supported but i64 is.\r\n";
const BAD_OFFSET: &str = "-ERR bit offset is not an integer or out of range\r\n";
const BAD_OVERFLOW: &str = "-ERR Invalid OVERFLOW type specified\r\n";
const ONLY_GET: &str = "-ERR BITFIELD_RO only supports the GET subcommand\r\n";

#[derive(Clone, Copy)]
enum Overflow {
    Wrap,
    Limit,
    Fail,
}

enum Operation {
    Get,
    Set(i64),
    Add(i64),
}

struct Field {
    is_signed: bool,
    width: usize,
    offset: usize,
    operation: Operation,
    overflow: Overflow,
}

impl Field {
    fn new(kind: &[u8], offset: &[u8], operation: Operation, overflow: Overflow) -> Outcome<Self> {
        let (is_signed, width) = match kind {
            [b'i', width @ ..] => (true, parse_number(width, 1..=64)),
            [b'u', width @ ..] => (false, parse_number(width, 1..=63)),
            _ => (false, None),
        };
        let width = width.ok_or(BAD_TYPE)?;
        let (number, unit) = match offset {
            [b'#', number @ ..] => (number, width),
            _ => (offset, 1),
        };
        let number = parse_number(number, 0..=(LENGTH_LIMIT * 8 - 1) / unit).ok_or(BAD_OFFSET)?;
        Ok(Field {
            is_signed,
            width: width as usize,
            offset: (number * unit) as usize,
            operation,
            overflow,
        })
    }

    fn end(&self) -> usize {
        match self.operation {
            Get => 0,
            Set(_) | Add(_) => (self.offset + self.width).div_ceil(8),
        }
    }

    fn window(&self, text: &[u8]) -> u128 {
        let mut window = [0; 16];
        let bytes = text.iter().skip(self.offset / 8);
        for (place, byte) in window.iter_mut().zip(bytes) {
            *place = *byte;
        }
        u128::from_be_bytes(window)
    }

    fn number(&self, bits: u128) -> i128 {
        if self.is_signed {
            bits as i128 >> (128 - self.width)
        } else {
            (bits >> (128 - self.width)) as i128
        }
    }

    fn read(&self, text: &[u8]) -> i128 {
        self.number(self.window(text) << (self.offset % 8))
    }

    fn write(&self, number: i128, text: &mut [u8]) {
        let place = |bits: u128| bits << (128 - self.width) >> (self.offset % 8);
        let window = self.window(text) & !place(u128::MAX) | place(number as u128);
        let bytes = text.iter_mut().skip(self.offset / 8);
        for (byte, changed) in bytes.zip(window.to_be_bytes()) {
            *byte = changed;
        }
    }

    fn change(&self, before: i128) -> Option<i128> {
        let wanted = match self.operation {
            Get => before,
            Set(number) if self.is_signed => number.into(),
            Set(number) => (number as u64).into(),
            Add(step) => before + i128::from(step),
        };
        let (least, most) = if self.is_signed {
            (-1 << (self.width - 1), (1 << (self.width - 1)) - 1)
        } else {
            (0, (1 << self.width) - 1)
        };
        let nearest = wanted.clamp(least, most);
        match self.overflow {
            Wrap => Some(self.number((wanted as u128) << (128 - self.width))),
            Limit => Some(nearest),
            Fail => (wanted == nearest).then_some(wanted),
        }
    }
}

fn read_fields(mut words: &[Key]) -> Outcome<Vec<Field>> {
    let mut fields = Vec::new();
    let mut overflow = Wrap;
    while let [name, arguments @ ..] = words {
        let name = name.to_ascii_uppercase();
        words = match (name.as_slice(), arguments) {
            (b"GET", [kind, offset, rest @ ..]) => {
                fields.push(Field::new(kind, offset, Get, overflow)?);
                rest
            }
            (b"SET" | b"INCRBY", [kind, offset, number, rest @ ..]) => {
                let mut field = Field::new(kind, offset, Get, overflow)?;
                let number = parse_number(number, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
                field.operation = if name == b"SET" {
                    Set(number)
                } else {
                    Add(number)
                };
                fields.push(field);
                rest
            }
            (b"OVERFLOW", [kind, rest @ ..]) => {
                overflow = match kind.to_ascii_uppercase().as_slice() {
                    b"WRAP" => Wrap,
                    b"SAT" => Limit,
                    b"FAIL" => Fail,
                    _ => return Err(BAD_OVERFLOW),
                };
                rest
            }
            _ => return Err(SYNTAX_ERROR),
        };
    }
    Ok(fields)
}

pub fn run(
    key: &[u8],
    words: &[Key],
    only_reads: bool,
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let fields = match read_fields(words) {
        Ok(fields) => fields,
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    match fields.iter().map(Field::end).max().unwrap_or(0) {
        0 => read_text(key, held, replies, |text, replies| {
            write!(replies, "*{}\r\n", fields.len()).ok()?;
            for field in &fields {
                write!(replies, ":{}\r\n", field.read(text)).ok()?;
            }
            Some(())
        })?,
        _ if only_reads => replies.extend(ONLY_GET.as_bytes()),
        end => change(key, &fields, end, protocol, held, replies)?,
    }
    Some(())
}

fn change(
    key: &[u8],
    fields: &[Field],
    end: usize,
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let is_new = shard.get(hash, key).is_none();
    let grows = match shard.get(hash, key).map(|item| &item.value) {
        Some(Value::Text(text)) => text.len() < end,
        Some(Value::Group(_)) => {
            replies.extend(WRONG_TYPE.as_bytes());
            return Some(());
        }
        None => true,
    };
    replies.extend(format!("*{}\r\n", fields.len()).into_bytes());
    let mut changes = 0;
    let replaced = change_text(&mut shard, hash, key, end, |text| {
        for field in fields {
            let before = field.read(text);
            let after = field.change(before);
            if let Some(after) = after.filter(|after| grows || *after != before) {
                field.write(after, text);
                changes += usize::from(!matches!(field.operation, Get));
            }
            let shown = match field.operation {
                Add(_) => after,
                Get | Set(_) => after.map(|_| before),
            };
            match shown {
                Some(number) => replies.extend(format!(":{number}\r\n").into_bytes()),
                None => missing(protocol, replies),
            }
        }
    })?;
    if grows || changes > 0 {
        shard.mark_changes(key, changes.saturating_sub(is_new.into()));
    }
    drop(shard);
    drop(replaced);
    Some(())
}
