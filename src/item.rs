use std::mem;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use crate::ends::End;
use crate::{CLOCK, Group, KEPT_BLOCK, Key, Outcome, Value, WRONG_TYPE};

pub struct Item {
    place: Place,
    pub end: End,
    pub used: AtomicU32,
    pub hash: u32,
}

const SHORT: usize = 22;
const _: () = assert!(size_of::<Item>() == 48);

enum Place {
    Short {
        key: u8,
        text: u8,
        bytes: [u8; SHORT],
    },
    Long {
        key: Key,
        value: Value,
    },
}

impl Place {
    fn short(key: &[u8], text: &[u8]) -> Option<Place> {
        let length = key.len() + text.len();
        if length > SHORT {
            return None;
        }
        let mut bytes = [0; SHORT];
        bytes[..key.len()].copy_from_slice(key);
        bytes[key.len()..length].copy_from_slice(text);
        Some(Place::Short {
            key: key.len() as u8,
            text: text.len() as u8,
            bytes,
        })
    }

    fn new(key: Key, value: Value) -> Place {
        let short = match &value {
            Value::Text(text) => Place::short(&key, text),
            Value::Group(_) => None,
        };
        short.unwrap_or(Place::Long { key, value })
    }
}

#[derive(Clone, Copy)]
pub enum View<'a> {
    Text(&'a [u8]),
    Group(&'a Group),
}

impl<'a> View<'a> {
    pub fn group(self) -> Outcome<&'a Group> {
        match self {
            View::Text(_) => Err(WRONG_TYPE),
            View::Group(group) => Ok(group),
        }
    }

    pub fn kind(self) -> &'static str {
        self.group().map_or("string", Group::kind)
    }

    pub fn to_value(self) -> Value {
        match self {
            View::Text(text) => Value::Text(text.into()),
            View::Group(group) => Value::Group(Box::new(group.clone())),
        }
    }
}

impl Value {
    pub fn view(&self) -> View<'_> {
        match self {
            Value::Text(text) => View::Text(text),
            Value::Group(group) => View::Group(group),
        }
    }
}

impl Item {
    pub fn new(key: Key, value: Value, end: End, hash: u32) -> Item {
        Item {
            place: Place::new(key, value),
            end,
            used: AtomicU32::new(CLOCK.load(Relaxed)),
            hash,
        }
    }

    pub fn is_short(&self) -> bool {
        matches!(self.place, Place::Short { .. })
    }

    pub fn key(&self) -> &[u8] {
        match &self.place {
            Place::Short { key, bytes, .. } => &bytes[..usize::from(*key)],
            Place::Long { key, .. } => key,
        }
    }

    pub fn value(&self) -> View<'_> {
        match &self.place {
            Place::Short { key, text, bytes } => {
                View::Text(&bytes[usize::from(*key)..][..usize::from(*text)])
            }
            Place::Long { value, .. } => value.view(),
        }
    }

    pub fn into_value(self) -> Value {
        match self.place {
            Place::Long { value, .. } => value,
            Place::Short { .. } => self.value().to_value(),
        }
    }

    pub fn group_mut(&mut self) -> Option<&mut Group> {
        match &mut self.place {
            Place::Long {
                value: Value::Group(group),
                ..
            } => Some(group),
            _ => None,
        }
    }

    pub fn text_mut(&mut self) -> Option<&mut [u8]> {
        match &mut self.place {
            Place::Short { key, text, bytes } => {
                Some(&mut bytes[usize::from(*key)..][..usize::from(*text)])
            }
            Place::Long {
                value: Value::Text(text),
                ..
            } => Some(text),
            _ => None,
        }
    }

    pub fn change_text(&mut self, change: impl FnOnce(&mut Vec<u8>)) {
        let mut text = self.take_text();
        change(&mut text);
        self.put_text(text);
    }

    fn take_text(&mut self) -> Vec<u8> {
        if let Place::Long {
            value: Value::Text(text),
            ..
        } = &mut self.place
        {
            return mem::take(text).into_vec();
        }
        self.text_mut().map_or(Vec::new(), |text| text.to_vec())
    }

    fn put_text(&mut self, text: Vec<u8>) {
        if let Some(place) = Place::short(self.key(), &text) {
            self.place = place;
            return;
        }
        let text = Value::Text(text.into());
        if let Place::Long { value, .. } = &mut self.place {
            *value = text;
        } else {
            self.place = Place::new(self.key().into(), text);
        }
    }

    pub fn keep_blocks(&mut self, before: &mut Item) {
        let (
            Place::Long { key, value },
            Place::Long {
                key: old,
                value: before,
            },
        ) = (&mut self.place, &mut before.place)
        else {
            return;
        };
        mem::swap(key, old);
        if let (Value::Text(text), Value::Text(other)) = (value, before)
            && text.len() == other.len()
            && text.len() <= KEPT_BLOCK
        {
            text.swap_with_slice(other);
            mem::swap(text, other);
        }
    }
}
