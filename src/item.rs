use std::mem;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use crate::ends::End;
use crate::{CLOCK, Group, KEPT_BLOCK, Key, Outcome, Value, WRONG_TYPE};

pub struct Item {
    key: Key,
    value: Value,
    pub end: End,
    pub used: AtomicU32,
    pub hash: u32,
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
            key,
            value,
            end,
            used: AtomicU32::new(CLOCK.load(Relaxed)),
            hash,
        }
    }

    pub fn key(&self) -> &[u8] {
        &self.key
    }

    pub fn value(&self) -> View<'_> {
        self.value.view()
    }

    pub fn into_value(self) -> Value {
        self.value
    }

    pub fn group_mut(&mut self) -> Option<&mut Group> {
        match &mut self.value {
            Value::Text(_) => None,
            Value::Group(group) => Some(group),
        }
    }

    pub fn text_mut(&mut self) -> Option<&mut [u8]> {
        match &mut self.value {
            Value::Text(text) => Some(text),
            Value::Group(_) => None,
        }
    }

    pub fn change_text(&mut self, change: impl FnOnce(&mut Vec<u8>)) {
        if let Value::Text(text) = &mut self.value {
            let mut bytes = mem::take(text).into_vec();
            change(&mut bytes);
            *text = bytes.into();
        }
    }

    pub fn keep_blocks(&mut self, before: &mut Item) {
        mem::swap(&mut self.key, &mut before.key);
        if let (Value::Text(text), Value::Text(other)) = (&mut self.value, &mut before.value)
            && text.len() == other.len()
            && text.len() <= KEPT_BLOCK
        {
            text.swap_with_slice(other);
            mem::swap(text, other);
        }
    }
}
