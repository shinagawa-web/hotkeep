use crate::packed::Packed;
use crate::sorted_set::SortedSet;
use crate::whole::{MOST_WHOLE, read_whole};
use crate::{Group, Hash, Item, Key, List, NEVER, Set, View};

pub const LONGEST: usize = 64;
pub const MOST_FIELDS: usize = 512;
pub const MOST_MEMBERS: usize = 128;
const EMBEDDED_ROOM: usize = 128;
const OBJECT_ROOM: usize = 12;
const EXPIRY_ROOM: usize = 8;
const SHORT_KEY: usize = 32;
const LIST_START: usize = 7;
const LIST_ROOM: usize = 8192;
const SORTED_SET_ROOM: usize = 4096;
const SCORE_ROOM: usize = 10;

impl Item {
    pub fn encoding(&self) -> &'static str {
        match self.value() {
            View::Text(text) if read_whole(text).is_some() => "int",
            View::Text(text) => ["raw", "embstr"][usize::from(self.is_embedded(text))],
            View::Group(group) => group.encoding(),
        }
    }

    fn is_embedded(&self, text: &[u8]) -> bool {
        let key = self.key().len() + if self.key().len() < SHORT_KEY { 3 } else { 5 };
        let expiry = EXPIRY_ROOM * usize::from(self.end.time() != NEVER);
        OBJECT_ROOM + key + expiry + text.len() <= EMBEDDED_ROOM
    }
}

impl Group {
    fn encoding(&self) -> &'static str {
        let (is_small, large) = match self {
            Group::Hash(hash) => (is_small_hash(hash.plain()), "hashtable"),
            Group::List(list) => (is_small_list(list), "quicklist"),
            Group::Set(set) => return set.encoding(),
            Group::SortedSet(set) => (is_small_sorted_set(set), "btree"),
            Group::Paths(_) => (false, "pathhash"),
            Group::Stream(_) => (false, "stream"),
        };
        [large, "listpack"][usize::from(is_small)]
    }
}

fn has_long(packed: &Packed) -> bool {
    packed.has_longer(LONGEST as u8)
}

fn is_small_hash(hash: &Hash) -> bool {
    match hash {
        Hash::Small(packed) => !has_long(packed),
        _ => matches!(hash, Hash::Large(large) if !large.was_large),
    }
}

impl Set {
    fn encoding(&self) -> &'static str {
        match self {
            Set::Digits(_) => "intset",
            Set::Whole(whole) if !whole.had_text() => "intset",
            Set::Whole(whole) if whole.is_table() => "hashtable",
            Set::Large(large) if large.was_large => "hashtable",
            Set::Table(_) => "hashtable",
            _ => "listpack",
        }
    }

    pub fn is_table_after(&self, added: &[Key]) -> bool {
        added.len() > MOST_MEMBERS && (added.len() > MOST_WHOLE || !self.is_whole_with(&added[0]))
    }

    fn is_whole_with(&self, first: &[u8]) -> bool {
        match self.len() {
            0 => read_whole(first).is_some(),
            _ => self.encoding() == "intset",
        }
    }

    pub fn lost_texts(&self) -> bool {
        let is_whole = match self {
            Set::Small(packed) => packed.entries(0).all(|name| read_whole(name).is_some()),
            Set::Large(large) => {
                let mut members = large.members.items.iter();
                members.all(|member| read_whole(&member.name).is_some())
            }
            _ => matches!(self, Set::Whole(_)),
        };
        is_whole && self.encoding() == "listpack"
    }
}

fn is_small_sorted_set(set: &SortedSet) -> bool {
    match set {
        SortedSet::Small(packed) => !has_long(packed),
        SortedSet::Large(_) => set.len() <= MOST_MEMBERS && is_wide(set),
    }
}

fn is_wide(set: &SortedSet) -> bool {
    let sizes = || set.members().map(|(name, _)| name.len());
    let room = sizes().map(|size| size + SCORE_ROOM).sum::<usize>();
    room >= SORTED_SET_ROOM && sizes().all(|size| size <= LONGEST)
}

fn is_small_list(list: &List) -> bool {
    let List::Large(large) = list else {
        return true;
    };
    let end = large.len().saturating_sub(1);
    let last = large.get(end).map_or(0, |value| value.len());
    let mut before = large.values(0..end);
    let room = before.try_fold(LIST_START + last, |room, value| {
        Some(room + list_room(&value)).filter(|room| *room <= LIST_ROOM)
    });
    room.is_some_and(|room| room <= LIST_ROOM)
}

fn list_room(value: &[u8]) -> usize {
    let content = read_whole(value).map_or_else(|| text_room(value.len()), number_room);
    content + if content < 128 { 1 } else { 2 }
}

fn text_room(size: usize) -> usize {
    size + match size {
        0..64 => 1,
        64..4096 => 2,
        _ => 5,
    }
}

fn number_room(number: i64) -> usize {
    match number {
        0..=127 => 1,
        -4096..=4095 => 2,
        -0x8000..=0x7fff => 3,
        -0x80_0000..=0x7f_ffff => 4,
        -0x8000_0000..=0x7fff_ffff => 5,
        _ => 9,
    }
}
