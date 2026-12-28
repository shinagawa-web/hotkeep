use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::error::Error;
use std::fmt::NumBuffer;
use std::future::poll_fn;
use std::hash::BuildHasher;
use std::hint::black_box;
use std::io::{self, ErrorKind, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::num::{NonZeroU16, NonZeroUsize};
use std::ops::{Deref, DerefMut, Range, RangeInclusive};
use std::pin::pin;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock};
use std::task::Poll;
use std::time::{Duration, Instant, SystemTime};
use std::{array, env, mem, slice, thread};

use tikv_jemallocator::Jemalloc;
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, Take, copy,
    sink,
};
use tokio::net::TcpStream;
use tokio::runtime::Builder;
use tokio::time::{sleep, timeout};

use packed::Packed;
use sorted_set::SortedSet;
use watch::{Mark, Watching};

mod keys;
mod lists;
mod packed;
mod scan;
mod sets;
mod sorted_set;
mod strings;
mod watch;

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
type Key = Box<[u8]>;
type Outcome<T> = std::result::Result<T, &'static str>;
type Locks = BTreeMap<usize, MutexGuard<'static, Table>>;

const REQUEST_LIMIT: u64 = 1024 * 1024 * 1024;
const ARGUMENT_MEMORY: u64 = 56;
const COUNT_LIMIT_BEFORE_LOGIN: i64 = 10;
const LENGTH_LIMIT_BEFORE_LOGIN: i64 = 16384;
const PIECE: usize = 65536;
const LIST_PIECE: usize = 4096;
const NAME_LIMIT: usize = 17;
const KEPT_ARGUMENTS: usize = 16;
const LINE_LIMIT: u64 = 65536;
const COUNT_LIMIT: i64 = 2147483647;
const LENGTH_LIMIT: i64 = 536870912;
const ERROR_LIMIT: usize = 128;
const REPLIES_LIMIT: usize = 65536;
const BULK_EXTRA: usize = 32;
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);
const CLOSE_LIMIT: Duration = Duration::from_secs(1);

const NEVER: i64 = i64::MIN;
const REMOVED_TOGETHER: usize = 16;
const REMOVE_PAUSE: Duration = Duration::from_millis(100);

const SAMPLES: usize = 8;
const ENTRY_MEMORY: usize = 68;
const EXPIRY_MEMORY: usize = 58;
const GROUP_MEMORY: usize = 32;
const HASH_MEMORY: usize = 64;
const LIST_MEMORY: usize = 48;
const SET_MEMORY: usize = 64;

const WRONG_TYPE: &str = "-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const NOT_A_NUMBER: &str = "-ERR value is not an integer or out of range\r\n";
const NOT_A_COUNT: &str = "-ERR value is out of range, must be positive\r\n";
const SYNTAX_ERROR: &str = "-ERR syntax error\r\n";
const NO_LOGIN: &str = "-NOAUTH Authentication required.\r\n";
const HELLO_NO_LOGIN: &str = "-NOAUTH HELLO must be called with the client already authenticated, \
    otherwise the HELLO <proto> AUTH <user> <pass> option can be used to authenticate the client \
    and select the RESP protocol version at the same time\r\n";
const EXEC_NO_LOGIN: &str =
    "-EXECABORT Transaction discarded because of: NOAUTH Authentication required.\r\n";
const WRONG_LOGIN: &str = "-WRONGPASS invalid username-password pair or user is disabled.\r\n";
const NO_PASSWORD: &str = "-ERR AUTH <password> called without any password configured for the \
    default user. Are you sure your configuration is correct?\r\n";

const SHARDS: usize = 1024;
const FREE: u32 = u32::MAX;
const NO_INDEX_LIMIT: usize = 16;

#[global_allocator]
static ALLOCATOR: Jemalloc = Jemalloc;

static DATA: LazyLock<[Shard; SHARDS]> = LazyLock::new(|| array::from_fn(|_| Shard::default()));
static HASHER: LazyLock<RandomState> = LazyLock::new(RandomState::new);
static MEMORY_LIMIT: OnceLock<usize> = OnceLock::new();
static PASSWORD: OnceLock<Vec<u8>> = OnceLock::new();
static STORED: Stored = Stored(AtomicUsize::new(0));
static CLOCK: AtomicU32 = AtomicU32::new(0);

#[repr(align(128))]
struct Stored(AtomicUsize);

#[derive(Default)]
#[repr(align(128))]
struct Shard(Mutex<Table>);

trait Row {
    fn key(&self) -> &[u8];
    fn hash(&self) -> u32;
}

struct Rows<T> {
    items: Vec<T>,
    index: Vec<u32>,
}

#[derive(Default)]
struct Table {
    rows: Rows<Item>,
    expiries: BTreeSet<(i64, Key)>,
    watched: BTreeMap<Key, Vec<Mark>>,
}

enum Access<'a> {
    Taken(MutexGuard<'static, Table>),
    Held(&'a mut Table),
}

struct Transaction {
    requests: Vec<Vec<Key>>,
    shards: BTreeSet<usize>,
    memory_left: u64,
    failed: bool,
}

#[derive(Clone)]
enum Hash {
    Small(Packed),
    Large(Box<LargeHash>),
}

#[derive(Clone, Default)]
struct LargeHash {
    fields: Rows<Field>,
    memory: usize,
}

#[derive(Clone)]
enum List {
    Small(Packed),
    Large(Box<LargeList>),
}

#[derive(Clone, Default)]
struct LargeList {
    values: VecDeque<Key>,
    memory: usize,
}

#[derive(Clone)]
struct Field {
    name: Key,
    value: Key,
    hash: u32,
}

#[derive(Clone)]
struct Member {
    name: Key,
    hash: u32,
}

#[derive(Clone)]
enum Set {
    Small(Packed),
    Large(Box<LargeSet>),
}

#[derive(Clone, Default)]
struct LargeSet {
    members: Rows<Member>,
    memory: usize,
}

#[derive(Clone)]
enum Group {
    Hash(Hash),
    List(List),
    Set(Set),
    SortedSet(SortedSet),
}

#[derive(Clone)]
enum Value {
    Text(Box<[u8]>),
    Group(Box<Group>),
}

struct Item {
    key: Key,
    value: Value,
    expiry: i64,
    used: AtomicU32,
    hash: u32,
}

#[derive(Default)]
struct SetOptions {
    expiry: Option<i64>,
    keeps_expiry: bool,
    condition: Option<bool>,
    reply: SetReply,
}

#[derive(Default, PartialEq)]
enum SetReply {
    #[default]
    Status,
    Number,
    Before,
}

impl Deref for Access<'_> {
    type Target = Table;

    fn deref(&self) -> &Table {
        match self {
            Access::Taken(table) => table,
            Access::Held(table) => table,
        }
    }
}

impl DerefMut for Access<'_> {
    fn deref_mut(&mut self) -> &mut Table {
        match self {
            Access::Taken(table) => table,
            Access::Held(table) => table,
        }
    }
}

impl Transaction {
    fn queue(&mut self, request: Vec<Key>) -> Option<()> {
        let memory = request
            .iter()
            .map(|part| part.len() as u64 + ARGUMENT_MEMORY)
            .sum::<u64>();
        self.memory_left = self.memory_left.checked_sub(memory + ARGUMENT_MEMORY)?;
        self.requests.push(request);
        Some(())
    }

    fn run(
        mut self,
        watching: &mut Watching,
        protocol: &mut i64,
        replies: &mut Vec<u8>,
    ) -> Option<()> {
        let mut held = Locks::new();
        self.shards.extend(watching.shards());
        for shard in self.shards {
            held.insert(shard, DATA[shard].0.lock().ok()?);
        }
        if watching.end(&mut held)? {
            let reply = if *protocol == 3 { "_\r\n" } else { "*-1\r\n" };
            replies.extend(reply.as_bytes());
            return Some(());
        }
        replies.extend(format!("*{}\r\n", self.requests.len()).into_bytes());
        for mut request in self.requests {
            let name = mem::take(&mut request[0]);
            run(&name, &mut request, protocol, &mut held, replies)?;
        }
        Some(())
    }
}

impl Default for Hash {
    fn default() -> Self {
        Hash::Small(Packed::default())
    }
}

impl Hash {
    fn len(&self) -> usize {
        match self {
            Hash::Small(packed) => packed.len() / 2,
            Hash::Large(large) => large.fields.items.len(),
        }
    }

    fn memory(&self) -> usize {
        match self {
            Hash::Small(packed) => packed.memory(),
            Hash::Large(large) => HASH_MEMORY + large.fields.room() + large.memory,
        }
    }

    fn get(&self, field: &[u8]) -> Option<&[u8]> {
        match self {
            Hash::Small(packed) => {
                let place = packed.find::<2>(field)?;
                Some(packed.entry(place + 1))
            }
            Hash::Large(large) => {
                let position = large.find(hash_key(field) as u32, field)?;
                Some(&large.fields.items[position].value)
            }
        }
    }

    fn visit(&self, mut show: impl FnMut(&[u8], &[u8]) -> Option<()>) -> Option<()> {
        match self {
            Hash::Small(packed) => {
                let mut entries = packed.entries(0);
                while let Some(field) = entries.next() {
                    show(field, entries.next()?)?;
                }
            }
            Hash::Large(large) => {
                for field in &large.fields.items {
                    show(&field.name, &field.value)?;
                }
            }
        }
        Some(())
    }

    fn reserve(&mut self, added: &[Key]) {
        if let Hash::Small(packed) = self {
            packed.reserve(added);
        }
    }

    fn enlarge(&mut self) {
        let mut large = LargeHash::default();
        self.visit(|field, value| {
            large.insert(field.into(), value.into());
            Some(())
        });
        *self = Hash::Large(Box::new(large));
    }

    fn insert(&mut self, pair: &mut [Key; 2]) -> Option<Key> {
        if matches!(self, Hash::Small(packed) if !packed.has_room(pair)) {
            self.enlarge();
        }
        match self {
            Hash::Small(packed) => {
                let Some(place) = packed.find::<2>(&pair[0]) else {
                    packed.insert(packed.len(), pair);
                    return None;
                };
                packed.replace(place + 1..place + 2, &pair[1..]);
                Some(Key::default())
            }
            Hash::Large(large) => {
                let [field, value] = pair;
                large.insert(mem::take(field), mem::take(value))
            }
        }
    }

    fn remove(&mut self, field: &[u8]) -> Option<Key> {
        match self {
            Hash::Small(packed) => {
                let place = packed.find::<2>(field)?;
                packed.remove(place, 2);
                Some(Key::default())
            }
            Hash::Large(large) => large.remove(field),
        }
    }
}

impl LargeHash {
    fn find(&self, hash: u32, name: &[u8]) -> Option<usize> {
        self.fields.find(hash, name)
    }

    fn insert(&mut self, name: Key, value: Key) -> Option<Key> {
        let hash = hash_key(&name) as u32;
        self.memory += allocated(value.len());
        if let Some(position) = self.find(hash, &name) {
            let replaced = mem::replace(&mut self.fields.items[position].value, value);
            self.memory -= allocated(replaced.len());
            return Some(replaced);
        }
        self.memory += allocated(name.len());
        self.fields.push(Field { name, value, hash });
        None
    }

    fn remove(&mut self, name: &[u8]) -> Option<Key> {
        let position = self.find(hash_key(name) as u32, name)?;
        let field = self.fields.remove_at(position);
        self.fields.shrink();
        self.memory -= allocated(field.name.len()) + allocated(field.value.len());
        Some(field.value)
    }
}

impl Default for List {
    fn default() -> Self {
        List::Small(Packed::default())
    }
}

impl List {
    fn len(&self) -> usize {
        match self {
            List::Small(packed) => packed.len(),
            List::Large(large) => large.values.len(),
        }
    }

    fn memory(&self) -> usize {
        match self {
            List::Small(packed) => packed.memory(),
            List::Large(large) => {
                let room = allocated(large.values.capacity() * size_of::<Key>());
                LIST_MEMORY + room + large.memory
            }
        }
    }

    fn get(&self, position: usize) -> Option<&[u8]> {
        match self {
            List::Small(packed) if position < packed.len() => Some(packed.entry(position)),
            List::Small(_) => None,
            List::Large(large) => large.values.get(position).map(Deref::deref),
        }
    }

    fn write(&self, range: Range<usize>, replies: &mut Vec<u8>) -> Option<()> {
        let count = range.len();
        match self {
            List::Small(packed) => {
                let entries = packed.entries(range.start);
                bulks('*', count, entries.take(count), replies)
            }
            List::Large(large) => bulks('*', count, large.values.range(range), replies),
        }
    }

    fn push(&mut self, values: &mut [Key], in_front: bool) {
        if let List::Small(packed) = self {
            if packed.has_room(values) {
                if in_front {
                    values.reverse();
                    packed.insert(0, values);
                } else {
                    packed.insert(packed.len(), values);
                }
                return;
            }
            let mut large = LargeList::default();
            let before = packed.entries(0).map(Key::from);
            large.push(&mut before.collect::<Vec<_>>(), false);
            *self = List::Large(Box::new(large));
        }
        if let List::Large(large) = self {
            large.push(values, in_front);
        }
    }

    fn take(&mut self, range: Range<usize>) -> Vec<Key> {
        match self {
            List::Small(packed) => {
                let count = range.len();
                let entries = packed.entries(range.start).take(count);
                let taken = entries.map(Key::from).collect();
                packed.remove(range.start, count);
                taken
            }
            List::Large(large) => large.take(range),
        }
    }
}

impl LargeList {
    fn push(&mut self, values: &mut [Key], in_front: bool) {
        self.memory += values_memory(values);
        self.values.reserve(values.len());
        let values = values.iter_mut().map(mem::take);
        if in_front {
            values.for_each(|value| self.values.push_front(value));
        } else {
            self.values.extend(values);
        }
    }

    fn take(&mut self, range: Range<usize>) -> Vec<Key> {
        let taken = self.values.drain(range).collect::<Vec<_>>();
        self.memory -= values_memory(&taken);
        if self.values.len() < self.values.capacity() / 4 {
            self.values.shrink_to(self.values.len() * 2);
        }
        taken
    }
}

impl Default for Set {
    fn default() -> Self {
        Set::Small(Packed::default())
    }
}

impl Set {
    fn len(&self) -> usize {
        match self {
            Set::Small(packed) => packed.len(),
            Set::Large(large) => large.members.items.len(),
        }
    }

    fn memory(&self) -> usize {
        match self {
            Set::Small(packed) => packed.memory(),
            Set::Large(large) => SET_MEMORY + large.members.room() + large.memory,
        }
    }

    fn contains(&self, name: &[u8]) -> bool {
        match self {
            Set::Small(packed) => packed.find::<1>(name).is_some(),
            Set::Large(large) => large.find(name).is_some(),
        }
    }

    fn write(&self, kind: char, replies: &mut Vec<u8>) -> Option<()> {
        match self {
            Set::Small(packed) => bulks(kind, packed.len(), packed.entries(0), replies),
            Set::Large(large) => {
                let names = large.members.items.iter().map(|member| &member.name);
                bulks(kind, names.len(), names, replies)
            }
        }
    }

    fn reserve(&mut self, added: &[Key]) {
        if let Set::Small(packed) = self {
            packed.reserve(added);
        }
    }

    fn add(&mut self, name: &mut Key) -> bool {
        match self {
            Set::Small(packed) => {
                let is_new = packed.find::<1>(name).is_none();
                let added = slice::from_ref(name);
                if is_new && packed.has_room(added) {
                    packed.insert(packed.len(), added);
                } else if is_new {
                    let mut large = LargeSet::default();
                    for name in packed.entries(0) {
                        large.add(&mut name.into());
                    }
                    large.add(name);
                    *self = Set::Large(Box::new(large));
                }
                is_new
            }
            Set::Large(large) => large.add(name),
        }
    }

    fn remove(&mut self, name: &[u8]) -> Option<Key> {
        match self {
            Set::Small(packed) => {
                packed.remove(packed.find::<1>(name)?, 1);
                Some(Key::default())
            }
            Set::Large(large) => Some(large.remove_at(large.find(name)?)),
        }
    }

    fn remove_at(&mut self, position: usize) -> Key {
        match self {
            Set::Small(packed) => {
                let name = packed.entry(position).into();
                packed.remove(position, 1);
                name
            }
            Set::Large(large) => large.remove_at(position),
        }
    }

    fn pop(&mut self, count: usize) -> Vec<Key> {
        let length = self.len();
        let left = length - count.min(length);
        let lengths = (left + 1..=length).rev();
        lengths
            .map(|length| self.remove_at(random() % length))
            .collect()
    }
}

impl LargeSet {
    fn find(&self, name: &[u8]) -> Option<usize> {
        self.members.find(hash_key(name) as u32, name)
    }

    fn add(&mut self, name: &mut Key) -> bool {
        let hash = hash_key(name) as u32;
        let is_new = self.members.find(hash, name).is_none();
        if is_new {
            self.memory += allocated(name.len());
            let name = mem::take(name);
            self.members.push(Member { name, hash });
        }
        is_new
    }

    fn remove_at(&mut self, position: usize) -> Key {
        let member = self.members.remove_at(position);
        self.members.shrink();
        self.memory -= allocated(member.name.len());
        member.name
    }
}

impl Group {
    fn memory(&self) -> usize {
        GROUP_MEMORY
            + match self {
                Group::Hash(hash) => hash.memory(),
                Group::List(list) => list.memory(),
                Group::Set(set) => set.memory(),
                Group::SortedSet(set) => set.memory(),
            }
    }

    fn len(&self) -> usize {
        match self {
            Group::Hash(hash) => hash.len(),
            Group::List(list) => list.len(),
            Group::Set(set) => set.len(),
            Group::SortedSet(set) => set.len(),
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Group::Hash(_) => "hash",
            Group::List(_) => "list",
            Group::Set(_) => "set",
            Group::SortedSet(_) => "zset",
        }
    }
}

impl Value {
    fn group(&self) -> Outcome<&Group> {
        match self {
            Value::Text(_) => Err(WRONG_TYPE),
            Value::Group(group) => Ok(group),
        }
    }

    fn kind(&self) -> &'static str {
        self.group().map_or("string", Group::kind)
    }
}

impl Item {
    fn memory(&self) -> usize {
        let key = allocated(self.key.len());
        let expiry = if self.expiry == NEVER {
            0
        } else {
            EXPIRY_MEMORY + key
        };
        let value = match &self.value {
            Value::Text(text) => allocated(text.len()),
            Value::Group(group) => group.memory(),
        };
        ENTRY_MEMORY + key + value + expiry
    }

    fn is_present(&self) -> bool {
        self.expiry == NEVER || self.expiry > now()
    }
}

impl Row for Item {
    fn key(&self) -> &[u8] {
        &self.key
    }

    fn hash(&self) -> u32 {
        self.hash
    }
}

impl Row for Field {
    fn key(&self) -> &[u8] {
        &self.name
    }

    fn hash(&self) -> u32 {
        self.hash
    }
}

impl Row for Member {
    fn key(&self) -> &[u8] {
        &self.name
    }

    fn hash(&self) -> u32 {
        self.hash
    }
}

impl<T> Default for Rows<T> {
    fn default() -> Self {
        Rows {
            items: Vec::new(),
            index: Vec::new(),
        }
    }
}

impl<T: Row> Rows<T> {
    fn room(&self) -> usize {
        allocated(self.items.capacity() * size_of::<T>())
            + allocated(self.index.capacity() * size_of::<u32>())
    }

    fn first_slot(&self, hash: u32) -> usize {
        ((u64::from(hash) * self.index.len() as u64) >> 32) as usize
    }

    fn next_slot(&self, slot: usize) -> usize {
        (slot + 1) % self.index.len()
    }

    fn position_bits(&self) -> u32 {
        u32::MAX >> (self.items.capacity() as u32).leading_zeros()
    }

    fn slot_content(&self, hash: u32, position: usize) -> u32 {
        hash.swap_bytes() & !self.position_bits() | position as u32
    }

    fn find(&self, hash: u32, key: &[u8]) -> Option<usize> {
        let is_wanted = |item: &T| item.hash() == hash && item.key() == key;
        if self.index.is_empty() {
            return self.items.iter().position(is_wanted);
        }
        let bits = self.position_bits();
        let wanted = self.slot_content(hash, 0);
        let mut slot = self.first_slot(hash);
        while self.index[slot] != FREE {
            let position = (self.index[slot] & bits) as usize;
            if self.index[slot] & !bits == wanted && is_wanted(&self.items[position]) {
                return Some(position);
            }
            slot = self.next_slot(slot);
        }
        None
    }

    fn find_slot(&self, hash: u32, content: u32) -> usize {
        let mut slot = self.first_slot(hash);
        while self.index[slot] != content {
            slot = self.next_slot(slot);
        }
        slot
    }

    fn free_slot(&mut self, mut free: usize) {
        let length = self.index.len();
        let mut slot = self.next_slot(free);
        while self.index[slot] != FREE {
            let position = self.index[slot] & self.position_bits();
            let first = self.first_slot(self.items[position as usize].hash());
            if (slot + length - first) % length >= (slot + length - free) % length {
                self.index[free] = self.index[slot];
                free = slot;
            }
            slot = self.next_slot(slot);
        }
        self.index[free] = FREE;
    }

    fn build_index(&mut self) {
        self.index = Vec::new();
        if self.items.capacity() > NO_INDEX_LIMIT {
            self.index = vec![FREE; self.items.capacity() * 2];
            for position in 0..self.items.len() {
                let hash = self.items[position].hash();
                let slot = self.find_slot(hash, FREE);
                self.index[slot] = self.slot_content(hash, position);
            }
        }
    }

    fn push(&mut self, item: T) {
        if self.items.len() == self.items.capacity() {
            self.items.reserve_exact(self.items.len() / 4 + 1);
            self.build_index();
        }
        if !self.index.is_empty() {
            let slot = self.find_slot(item.hash(), FREE);
            self.index[slot] = self.slot_content(item.hash(), self.items.len());
        }
        self.items.push(item);
    }

    fn remove_at(&mut self, position: usize) -> T {
        if self.index.is_empty() {
            return self.items.swap_remove(position);
        }
        let last = self.items.len() - 1;
        let hash = self.items[position].hash();
        let free = self.find_slot(hash, self.slot_content(hash, position));
        let hash = self.items[last].hash();
        let moved = self.find_slot(hash, self.slot_content(hash, last));
        self.index[moved] = self.slot_content(hash, position);
        let item = self.items.swap_remove(position);
        self.free_slot(free);
        item
    }

    fn shrink(&mut self) {
        if self.items.len() < self.items.capacity() / 4 {
            self.items.shrink_to(self.items.len() * 2);
            self.build_index();
        }
    }
}

impl Table {
    fn find(&self, hash: u64, key: &[u8]) -> Option<usize> {
        self.rows.find(hash as u32, key)
    }

    fn get(&self, hash: u64, key: &[u8]) -> Option<&Item> {
        let item = Some(&self.rows.items[self.find(hash, key)?]);
        let item = item.filter(|item| item.is_present())?;
        item.used.store(CLOCK.load(Relaxed), Relaxed);
        Some(item)
    }

    fn insert(&mut self, hash: u64, key: Key, value: Value, expiry: i64) -> Option<Item> {
        self.mark_changed(&key);
        let found = self.find(hash, &key);
        let item = Item {
            key,
            value,
            expiry,
            used: AtomicU32::new(CLOCK.load(Relaxed)),
            hash: hash as u32,
        };
        let before = found.map_or(NEVER, |position| self.rows.items[position].expiry);
        change_expiry(&mut self.expiries, &item.key, before, expiry);
        let memory = item.memory();
        if let Some(position) = found {
            let replaced = mem::replace(&mut self.rows.items[position], item);
            change_stored(replaced.memory(), memory);
            return Some(replaced);
        }
        change_stored(0, memory);
        self.rows.push(item);
        None
    }

    fn remove(&mut self, hash: u64, key: &[u8]) -> Option<Item> {
        let position = self.find(hash, key)?;
        Some(self.remove_at(position))
    }

    fn remove_at(&mut self, position: usize) -> Item {
        let item = self.rows.remove_at(position);
        change_expiry(&mut self.expiries, &item.key, item.expiry, NEVER);
        change_stored(item.memory(), 0);
        self.mark_changed(&item.key);
        item
    }

    fn sample(&self) -> Option<(u32, usize)> {
        let position = random() % self.rows.items.len().max(1);
        let item = self.rows.items.get(position)?;
        Some((item.used.load(Relaxed), position))
    }

    fn remove_sample(&mut self, used: u32, position: usize) -> Option<Item> {
        let item = self.rows.items.get(position);
        item.filter(|item| item.used.load(Relaxed) == used)?;
        let removed = self.remove_at(position);
        self.rows.shrink();
        Some(removed)
    }

    fn expire(&mut self, hash: u64, key: &[u8], expiry: i64) -> bool {
        let found = self
            .find(hash, key)
            .map(|position| &mut self.rows.items[position]);
        let Some(item) = found.filter(|item| item.is_present()) else {
            return false;
        };
        let memory = item.memory();
        let before = mem::replace(&mut item.expiry, expiry);
        change_stored(memory, item.memory());
        change_expiry(&mut self.expiries, key, before, expiry);
        self.mark_changed(key);
        true
    }

    fn remove_expired(&mut self, now: i64) -> Vec<Item> {
        let mut removed = Vec::new();
        while removed.len() < REMOVED_TOGETHER
            && let Some((_, key)) = self.expiries.first().filter(|(expiry, _)| *expiry <= now)
        {
            let position = self.find(hash_key(key), key);
            removed.extend(position.map(|position| self.remove_at(position)));
        }
        removed
    }
}

fn main() -> Result<()> {
    let arguments = env::args().skip(1).collect::<Vec<_>>().join(" ");
    let port = arguments
        .strip_prefix("--port ")
        .and_then(|port| port.parse::<NonZeroU16>().ok())
        .ok_or("usage: hotkeep --port <port>")?;
    if let Some(limit) = env::var_os("MAX_MEMORY") {
        let limit = limit.to_str().and_then(read_memory_limit);
        let limit = limit.ok_or("MAX_MEMORY must be a size such as 100mb or 1gb")?;
        MEMORY_LIMIT.get_or_init(|| limit);
    }
    if let Some(password) = env::var_os("PASSWORD").filter(|password| !password.is_empty()) {
        PASSWORD.get_or_init(|| password.into_encoded_bytes());
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port.get()))?;
    listener.set_nonblocking(true)?;

    let mut workers = Vec::new();
    for _ in 0..thread::available_parallelism()?.get() {
        let runtime = Builder::new_current_thread()
            .enable_all()
            .event_interval(128)
            .build()?;
        let listener = listener.try_clone()?;
        let listener = runtime.block_on(async { tokio::net::TcpListener::from_std(listener) })?;
        workers.push((runtime, listener));
    }
    thread::scope(|scope| {
        for (runtime, listener) in workers {
            scope.spawn(move || runtime.block_on(accept(listener)));
        }
        scope.spawn(remove_expired);
        Ok(())
    })
}

fn read_memory_limit(text: &str) -> Option<usize> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let (number, unit) = text.split_at(digits);
    let unit = match unit.to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" => 1000,
        "kb" => 1 << 10,
        "m" => 1_000_000,
        "mb" => 1 << 20,
        "g" => 1_000_000_000,
        "gb" => 1 << 30,
        _ => return None,
    };
    number.parse::<NonZeroUsize>().ok()?.get().checked_mul(unit)
}

fn remove_expired() {
    let start = Instant::now();
    loop {
        let time = start.elapsed().as_millis() / REMOVE_PAUSE.as_millis();
        CLOCK.store(time as u32, Relaxed);
        let now = now();
        let mut more = false;
        for shard in DATA.iter() {
            let table = shard.0.lock().ok();
            let removed = table.map(|mut table| table.remove_expired(now));
            more |= removed.is_some_and(|removed| removed.len() == REMOVED_TOGETHER);
        }
        if !more {
            thread::sleep(REMOVE_PAUSE);
        }
    }
}

async fn make_room() {
    let Some(limit) = MEMORY_LIMIT.get() else {
        return;
    };
    let mut tried = 0;
    while STORED.0.load(Relaxed) > *limit {
        remove_unused();
        tried += 1;
        if tried % REMOVED_TOGETHER == 0 {
            let_others_read().await;
        }
    }
}

fn remove_unused() {
    let samples = (0..SAMPLES).filter_map(|_| {
        let shard = &DATA[random() % SHARDS];
        let (used, position) = shard.0.lock().ok()?.sample()?;
        Some((used, position, shard))
    });
    if let Some((used, position, shard)) = samples.min_by_key(|(used, ..)| *used) {
        let table = shard.0.lock().ok();
        let removed = table.map(|mut table| table.remove_sample(used, position));
        drop(removed);
    }
}

fn random() -> usize {
    RandomState::new().hash_one(()) as usize
}

fn allocated(length: usize) -> usize {
    let least = if length > 8 { 16 } else { 8 };
    let step = (length.next_power_of_two() / 8).clamp(least, 4096);
    (length + step - 1) & !(step - 1)
}

fn values_memory(values: &[Key]) -> usize {
    values.iter().map(|value| allocated(value.len())).sum()
}

fn change_stored(before: usize, after: usize) {
    if before != after && MEMORY_LIMIT.get().is_some() {
        STORED.0.fetch_add(after.wrapping_sub(before), Relaxed);
    }
}

fn now() -> i64 {
    let time = SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default();
    time.as_millis() as i64
}

fn change_expiry(expiries: &mut BTreeSet<(i64, Key)>, key: &[u8], before: i64, after: i64) {
    if before == after {
        return;
    }
    if before != NEVER {
        expiries.remove(&(before, key.into()));
    }
    if after != NEVER {
        expiries.insert((after, key.into()));
    }
}

fn lock_shard(hash: u64, held: &mut Locks) -> Option<Access<'_>> {
    let shard = find_shard(hash);
    match held.get_mut(&shard) {
        Some(table) => Some(Access::Held(table)),
        None => DATA[shard].0.lock().ok().map(Access::Taken),
    }
}

fn hash_key(key: &[u8]) -> u64 {
    HASHER.hash_one(key)
}

fn find_shard(hash: u64) -> usize {
    (hash >> 32) as usize % SHARDS
}

async fn accept(listener: tokio::net::TcpListener) {
    loop {
        if let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve(stream));
        } else {
            sleep(ACCEPT_PAUSE).await;
        }
    }
}

async fn serve(mut stream: TcpStream) -> Result<()> {
    stream.set_nodelay(true)?;
    let (input, mut output) = stream.split();
    let mut input = BufReader::new(input);
    let mut protocol = 2;
    let mut logged_in = PASSWORD.get().is_none();
    let mut transaction = None::<Transaction>;
    let mut watching = Watching::default();
    let mut replies = Vec::new();
    let mut request = Vec::new();
    loop {
        if input.buffer().is_empty() {
            if !replies.is_empty() {
                let_others_read().await;
                send(&mut output, &mut replies).await?;
            }
            input.fill_buf().await?;
        }
        let read = if logged_in && let Some(length) = read_buffered(input.buffer(), &mut request) {
            input.consume(length);
            Ok(())
        } else {
            request.clear();
            let limit = transaction
                .as_ref()
                .map_or(REQUEST_LIMIT, |open| open.memory_left);
            let mut next = pin!(read_request((&mut input).take(limit), logged_in));
            let read = match poll_fn(|context| Poll::Ready(next.as_mut().poll(context))).await {
                Poll::Ready(read) => read,
                Poll::Pending => {
                    if !replies.is_empty() {
                        let_others_read().await;
                        send(&mut output, &mut replies).await?;
                    }
                    next.await
                }
            };
            read.map(|read| request = read)
        };
        let answered = match read {
            Ok(()) if request.is_empty() => continue,
            Ok(()) => {
                answer(
                    &mut request,
                    &mut logged_in,
                    &mut transaction,
                    &mut watching,
                    &mut protocol,
                    &mut output,
                    &mut replies,
                )
                .await
            }
            Err(error) => {
                if error.kind() == ErrorKind::InvalidData {
                    replies.extend(format!("-ERR Protocol error: {error}\r\n").into_bytes());
                }
                None
            }
        };
        request.clear();
        request.shrink_to(KEPT_ARGUMENTS);
        make_room().await;
        if answered.is_none() {
            output.write_all(&replies).await?;
            output.shutdown().await?;
            let _ = timeout(CLOSE_LIMIT, copy(&mut input, &mut sink())).await;
            return Ok(());
        }
        if replies.len() >= REPLIES_LIMIT {
            send(&mut output, &mut replies).await?;
        }
    }
}

async fn send(output: &mut (impl AsyncWrite + Unpin), replies: &mut Vec<u8>) -> io::Result<()> {
    output.write_all(replies).await?;
    if replies.capacity() > REPLIES_LIMIT {
        *replies = Vec::new();
    } else {
        replies.clear();
    }
    Ok(())
}

async fn let_others_read() {
    let mut waited = false;
    poll_fn(|context| {
        if mem::replace(&mut waited, true) {
            return Poll::Ready(());
        }
        context.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}

fn read_buffered(buffer: &[u8], request: &mut Vec<Key>) -> Option<usize> {
    let mut rest = buffer;
    let count = buffered_number(&mut rest, b'*', i64::MIN..=COUNT_LIMIT)?;
    for _ in 0..count {
        let length = buffered_number(&mut rest, b'$', 0..=LENGTH_LIMIT)?;
        let (part, after) = rest.split_at_checked(usize::try_from(length).ok()?)?;
        rest = after.strip_prefix(b"\r\n")?;
        request.push(part.into());
    }
    Some(buffer.len() - rest.len())
}

fn buffered_number(rest: &mut &[u8], kind: u8, allowed: RangeInclusive<i64>) -> Option<i64> {
    let line = rest.strip_prefix(&[kind])?;
    let end = line.iter().position(|byte| *byte == b'\r')?;
    let (digits, after) = line.split_at(end);
    *rest = after.strip_prefix(b"\r\n")?;
    parse_number(digits, allowed)
}

async fn read_request(
    mut input: Take<impl AsyncBufRead + Unpin>,
    logged_in: bool,
) -> io::Result<Vec<Key>> {
    if input.fill_buf().await?.first() != Some(&b'*') {
        let line = read_until(&mut input, b'\n', "too big inline request").await?;
        if line.contains(&0) {
            return Err(protocol_error("embedded NUL byte in inline request"));
        }
        return split_words(&line).ok_or_else(|| protocol_error("unbalanced quotes in request"));
    }
    let line = read_line(&mut input, "too big mbulk count string").await?;
    let count = parse_number(&line[1..], i64::MIN..=COUNT_LIMIT)
        .ok_or_else(|| protocol_error("invalid multibulk length"))?;
    if !logged_in && count > COUNT_LIMIT_BEFORE_LOGIN {
        return Err(protocol_error("unauthenticated multibulk length"));
    }
    let mut full = Vec::new();
    let mut last = Vec::new();
    for _ in 0..count {
        let line = read_line(&mut input, "too big bulk count string").await?;
        let length = line.strip_prefix(b"$").ok_or_else(|| {
            let first = line.first().filter(|byte| **byte != b'\n');
            let first = char::from(*first.unwrap_or(&b' '));
            protocol_error(&format!("expected '$', got '{first}'"))
        })?;
        let length = parse_number(length, 0..=LENGTH_LIMIT)
            .ok_or_else(|| protocol_error("invalid bulk length"))?;
        if !logged_in && length > LENGTH_LIMIT_BEFORE_LOGIN {
            return Err(protocol_error("unauthenticated bulk length"));
        }
        input.set_limit(input.limit().saturating_sub(ARGUMENT_MEMORY));
        let length = usize::try_from(length).map_err(io::Error::other)?;
        let mut part = Vec::with_capacity(length.min(PIECE * 4));
        while part.len() < length {
            let start = part.len();
            part.resize(length.min(start + PIECE), 0);
            input.read_exact(&mut part[start..]).await?;
        }
        let part = part.into();
        read_end(&mut input, *b"\r\n").await?;
        if last.len() == LIST_PIECE {
            full.push(mem::take(&mut last));
        }
        last.push(part);
    }
    if full.is_empty() {
        return Ok(last);
    }
    let mut request = Vec::with_capacity(full.len() * LIST_PIECE + last.len());
    for piece in full {
        request.extend(piece);
    }
    request.extend(last);
    Ok(request)
}

async fn read_line(input: &mut (impl AsyncBufRead + Unpin), too_long: &str) -> io::Result<Vec<u8>> {
    let line = read_until(input, b'\r', too_long).await?;
    read_end(input, *b"\n").await?;
    Ok(line)
}

async fn read_until(
    input: &mut (impl AsyncBufRead + Unpin),
    end: u8,
    too_long: &str,
) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    let mut input = input.take(LINE_LIMIT + 1);
    input.read_until(end, &mut line).await?;
    if line.pop_if(|last| *last == end).is_some() {
        Ok(line)
    } else if input.limit() == 0 {
        Err(protocol_error(too_long))
    } else {
        Err(ErrorKind::UnexpectedEof.into())
    }
}

async fn read_end<const LENGTH: usize>(
    input: &mut (impl AsyncBufRead + Unpin),
    expected: [u8; LENGTH],
) -> io::Result<()> {
    let mut end = [0; LENGTH];
    input.read_exact(&mut end).await?;
    if end != expected {
        return Err(protocol_error("invalid CRLF in request"));
    }
    Ok(())
}

fn protocol_error(text: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, text)
}

fn parse_number(digits: &[u8], allowed: RangeInclusive<i64>) -> Option<i64> {
    let number = str::from_utf8(digits).ok()?.parse().ok()?;
    let padded = matches!(digits, [b'+', ..] | [b'0', _, ..] | [b'-', b'0', ..]);
    (allowed.contains(&number) && !padded).then_some(number)
}

fn split_words(line: &[u8]) -> Option<Vec<Key>> {
    let mut words = Vec::new();
    let mut word = None::<Vec<u8>>;
    let mut quote = None;
    let mut rest = line.strip_suffix(b"\r").unwrap_or(line);
    while let Some((&byte, after)) = rest.split_first() {
        rest = after;
        match (quote, byte) {
            (Some(open), _) if open == byte => quote = None,
            (Some(open), b'\\') => {
                let (byte, after) = read_escape(open, rest).unwrap_or((byte, rest));
                word.get_or_insert_default().push(byte);
                rest = after;
            }
            (None, b'\'' | b'"') => {
                quote = Some(byte);
                word.get_or_insert_default();
            }
            (None, _) if byte.is_ascii_whitespace() => words.extend(word.take().map(Key::from)),
            _ => word.get_or_insert_default().push(byte),
        }
    }
    words.extend(word.map(Key::from));
    quote.is_none().then_some(words)
}

fn read_escape(quote: u8, text: &[u8]) -> Option<(u8, &[u8])> {
    let (&escaped, rest) = text.split_first()?;
    if rest.is_empty() || (quote == b'\'' && escaped != b'\'') {
        return None;
    }
    let byte = match escaped {
        b'n' => b'\n',
        b'r' => b'\r',
        b't' => b'\t',
        b'a' => 7,
        b'b' => 8,
        b'x' => return Some(read_hexadecimal(rest).unwrap_or((escaped, rest))),
        _ => escaped,
    };
    Some((byte, rest))
}

fn read_hexadecimal(text: &[u8]) -> Option<(u8, &[u8])> {
    let (digits, rest) = text.split_at_checked(2)?;
    let digits = str::from_utf8(digits).ok()?;
    let byte = u8::from_str_radix(digits, 16).ok()?;
    (!digits.starts_with('+')).then_some((byte, rest))
}

async fn answer(
    request: &mut Vec<Key>,
    logged_in: &mut bool,
    transaction: &mut Option<Transaction>,
    watching: &mut Watching,
    protocol: &mut i64,
    output: &mut (impl AsyncWrite + Unpin),
    replies: &mut Vec<u8>,
) -> Option<()> {
    let first = request.first()?;
    let mut name = [0; NAME_LIMIT];
    let name = &mut name[..first.len().min(NAME_LIMIT)];
    name.copy_from_slice(&first[..name.len()]);
    name.make_ascii_uppercase();
    let name = &*name;
    if !*logged_in {
        if let Err(error) = check_before_login(name, request) {
            replies.extend(error);
            return Some(());
        }
        *logged_in = name != b"QUIT";
    }
    if name == b"EXEC" {
        match transaction.take() {
            None => replies.extend(b"-ERR EXEC without MULTI\r\n"),
            Some(open) if open.failed => {
                watching.end(&mut Locks::new())?;
                replies.extend(b"-EXECABORT Transaction discarded because of previous errors.\r\n")
            }
            Some(_) if request.len() > 1 => {
                watching.end(&mut Locks::new())?;
                replies.extend(
                    b"-EXECABORT Transaction discarded because of: invalid check condition syntax\r\n",
                )
            }
            Some(open) => open.run(watching, protocol, replies)?,
        }
        return Some(());
    }
    if name == b"DISCARD" && request.len() == 1 && transaction.take().is_some() {
        watching.end(&mut Locks::new())?;
        replies.extend(b"+OK\r\n");
        return Some(());
    }
    if let Some(open) = transaction {
        if let Some(keys) = find_keys(name, request) {
            let keys = keys
                .iter()
                .step_by(1 + usize::from(name.starts_with(b"MSET")));
            open.shards
                .extend(keys.map(|key| find_shard(hash_key(key))));
            if keys::needs_all_shards(name) {
                open.shards.extend(0..SHARDS);
            }
            request[0] = name.into();
            request.shrink_to_fit();
            open.queue(mem::take(request))?;
            replies.extend(b"+QUEUED\r\n");
            return Some(());
        }
        open.failed = true;
    } else if name == b"MULTI" && request.len() == 1 {
        *transaction = Some(Transaction {
            requests: Vec::new(),
            shards: BTreeSet::new(),
            memory_left: REQUEST_LIMIT,
            failed: false,
        });
        replies.extend(b"+OK\r\n");
        return Some(());
    } else if name == b"WATCH" && request.len() > 1 {
        watching.add(&mut request[1..])?;
        replies.extend(b"+OK\r\n");
        return Some(());
    } else if name == b"UNWATCH" && request.len() == 1 {
        watching.end(&mut Locks::new())?;
    } else if name == b"MGET" && request.len() > 1 {
        replies.extend(format!("*{}\r\n", request.len() - 1).into_bytes());
        for key in &request[1..] {
            get(name, key, *protocol, &mut Locks::new(), replies)?;
            if replies.len() >= REPLIES_LIMIT {
                send(output, replies).await.ok()?;
            }
        }
        return Some(());
    }
    run(name, request, protocol, &mut Locks::new(), replies)
}

fn find_keys<'a>(name: &[u8], request: &'a [Key]) -> Option<&'a [Key]> {
    match (name, request.len()) {
        (b"PING" | b"INFO" | b"HELLO", _) | (b"ECHO", 2) | (b"UNWATCH", 1) => Some(&[]),
        (b"SCAN" | b"AUTH", 2..) | (b"SELECT", 2) => Some(&[]),
        (b"CLIENT", 3) if request[1].eq_ignore_ascii_case(b"SETNAME") => Some(&[]),
        (b"GET" | b"INCR" | b"DECR" | b"TTL" | b"HGETALL" | b"HLEN" | b"HKEYS" | b"HVALS", 2)
        | (b"LLEN" | b"SMEMBERS" | b"SCARD" | b"ZCARD", 2)
        | (b"ZREM" | b"ZRANK", 3..)
        | (b"ZSCORE", 3)
        | (b"HSCAN", 3..)
        | (b"ZREVRANK" | b"ZMSCORE" | b"ZSCAN", 3..)
        | (b"ZPOPMIN" | b"ZPOPMAX", 2..)
        | (b"ZREVRANGEBYSCORE", 4..)
        | (b"ZREMRANGEBYRANK", 4)
        | (b"ZINCRBY", 4)
        | (b"ZADD" | b"ZRANGE" | b"ZRANGEBYSCORE", 4..)
        | (b"ZREVRANGE", 4..)
        | (b"ZCOUNT" | b"ZREMRANGEBYSCORE", 4)
        | (b"LINDEX", 3)
        | (b"LRANGE" | b"LTRIM", 4)
        | (b"LPOP" | b"RPOP" | b"SPOP", 2..)
        | (b"LPUSH" | b"RPUSH" | b"SADD" | b"SREM" | b"SISMEMBER", 3..)
        | (b"INCRBY" | b"DECRBY" | b"HGET" | b"HEXISTS", 3)
        | (b"HINCRBY" | b"HSETNX" | b"SETEX", 4)
        | (b"HMGET" | b"HDEL", 3..)
        | (b"HSET" | b"HMSET", 4..)
        | (b"GETDEL" | b"PTTL" | b"PERSIST" | b"TYPE", 2)
        | (b"SETNX", 3)
        | (b"STRLEN", 2)
        | (b"GETEX", 2..)
        | (b"APPEND" | b"GETSET" | b"INCRBYFLOAT", 3)
        | (b"PSETEX" | b"GETRANGE" | b"SETRANGE", 4)
        | (b"HINCRBYFLOAT" | b"LSET" | b"LREM", 4)
        | (b"HSTRLEN", 3)
        | (b"HRANDFIELD", 2..)
        | (b"LINSERT", 5)
        | (b"LPOS" | b"LPUSHX" | b"RPUSHX", 3..)
        | (b"SET" | b"EXPIRE" | b"PEXPIRE", 3..) => Some(&request[1..2]),
        (b"KEYS", 2) | (b"DBSIZE" | b"RANDOMKEY", 1) | (b"FLUSHALL" | b"FLUSHDB", _) => Some(&[]),
        (b"EXPIRETIME" | b"PEXPIRETIME", 2) | (b"EXPIREAT" | b"PEXPIREAT", 3..) => {
            Some(&request[1..2])
        }
        (b"RENAME" | b"RENAMENX", 3) | (b"COPY", 3..) => Some(&request[1..3]),
        (b"TOUCH", 2..) => Some(&request[1..]),
        (b"MGET" | b"EXISTS" | b"DEL" | b"UNLINK", 2..) | (b"MSET" | b"MSETNX", 3..) => {
            Some(&request[1..])
        }
        (b"SMISMEMBER" | b"SSCAN", 3..) | (b"SRANDMEMBER", 2..) => Some(&request[1..2]),
        (b"SMOVE", 4) => Some(&request[1..3]),
        (b"SINTER" | b"SUNION" | b"SDIFF", 2..)
        | (b"SINTERSTORE" | b"SUNIONSTORE" | b"SDIFFSTORE", 3..) => Some(&request[1..]),
        (b"LMOVE", 5) | (b"RPOPLPUSH", 3) => Some(&request[1..3]),
        _ => None,
    }
}

fn run(
    name: &[u8],
    request: &mut [Key],
    protocol: &mut i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match (name, &mut *request) {
        (b"POST" | b"HOST:", _) => return None,
        (b"PING", [_]) => replies.extend(b"+PONG\r\n"),
        (b"PING" | b"ECHO", [_, message]) => bulk(message, replies)?,
        (b"INFO", [_, sections @ ..]) => info(sections, *protocol, replies)?,
        (b"QUIT", _) => {
            replies.extend(b"+OK\r\n");
            return None;
        }
        (b"HELLO", [_]) => replies.extend(describe_server(*protocol)),
        (b"HELLO", [_, version, options @ ..]) => match read_hello(version, options) {
            Ok((version, _)) => {
                *protocol = version;
                replies.extend(describe_server(version));
            }
            Err(error) => replies.extend(error),
        },
        (b"AUTH", [_, login @ ..]) => {
            let error = check_login(login).err();
            replies.extend(error.unwrap_or("+OK\r\n").as_bytes());
        }
        (b"SELECT", [_, number]) => replies.extend(select(number).as_bytes()),
        (b"CLIENT", [_, subcommand, arguments @ ..]) => match check_client(subcommand, arguments) {
            Ok(()) => replies.extend(b"+OK\r\n"),
            Err(error) => replies.extend(error),
        },
        (b"MULTI", [_]) => {
            replies.extend(b"-ERR Command 'multi' not allowed inside a transaction\r\n");
        }
        (b"WATCH", [_, _, ..]) => {
            replies.extend(b"-ERR Command 'watch' not allowed inside a transaction\r\n");
        }
        (b"UNWATCH", [_]) => replies.extend(b"+OK\r\n"),
        (b"DISCARD", [_]) => replies.extend(b"-ERR DISCARD without MULTI\r\n"),
        (b"GET", [_, key]) => get(name, key, *protocol, held, replies)?,
        (b"MGET", [_, _, ..]) => {
            replies.extend(format!("*{}\r\n", request.len() - 1).into_bytes());
            for key in &request[1..] {
                get(name, key, *protocol, held, replies)?;
            }
        }
        (b"EXISTS" | b"TOUCH", [_, _, ..]) => {
            let mut found = 0;
            for key in &request[1..] {
                let hash = hash_key(key);
                found += usize::from(lock_shard(hash, held)?.get(hash, key).is_some());
            }
            replies.extend(format!(":{found}\r\n").into_bytes());
        }
        (b"INCR", [_, key]) => add(key, 1, held, replies)?,
        (b"DECR", [_, key]) => add(key, -1, held, replies)?,
        (b"INCRBY" | b"DECRBY", [_, key, step]) => match parse_number(step, i64::MIN..=i64::MAX) {
            Some(step) if name == b"INCRBY" => add(key, step, held, replies)?,
            Some(i64::MIN) => replies.extend(b"-ERR decrement would overflow\r\n"),
            Some(step) => add(key, -step, held, replies)?,
            None => replies.extend(NOT_A_NUMBER.as_bytes()),
        },
        (b"HGET" | b"HEXISTS", [_, _, _])
        | (b"HMGET", [_, _, _, ..])
        | (b"HGETALL" | b"HLEN" | b"HKEYS" | b"HVALS", [_, _]) => {
            read_hash(name, request, *protocol, held, replies)?
        }
        (b"HSET" | b"HMSET", [_, key, fields @ ..])
            if !fields.is_empty() && fields.len() % 2 == 0 =>
        {
            let mut replaced = Vec::new();
            change_hash(key, true, held, replies, |hash| {
                hash.reserve(fields);
                for pair in fields.as_chunks_mut().0 {
                    replaced.extend(hash.insert(pair));
                }
                let added = (fields.len() / 2 - replaced.len()) as i64;
                Ok((name == b"HSET").then_some(added))
            })?;
        }
        (b"HSETNX", [_, key, field, value]) => change_hash(key, true, held, replies, |hash| {
            if hash.get(field).is_some() {
                return Err(":0\r\n");
            }
            hash.insert(&mut [mem::take(field), mem::take(value)]);
            Ok(Some(1))
        })?,
        (b"HDEL", [_, key, fields @ ..]) if !fields.is_empty() => {
            let mut removed = Vec::new();
            change_hash(key, false, held, replies, |hash| {
                removed.extend(fields.iter().filter_map(|field| hash.remove(field)));
                Ok(Some(removed.len() as i64))
            })?;
        }
        (b"HINCRBY", [_, key, field, step]) => match parse_number(step, i64::MIN..=i64::MAX) {
            Some(step) => change_hash(key, true, held, replies, |hash| {
                let before = hash.get(field);
                let sum = add_step(before, step, "-ERR hash value is not an integer\r\n")?;
                hash.insert(&mut [mem::take(field), sum.to_string().into_bytes().into()]);
                Ok(Some(sum))
            })?,
            None => replies.extend(NOT_A_NUMBER.as_bytes()),
        },
        (b"LPUSH" | b"RPUSH", [_, key, values @ ..]) if !values.is_empty() => {
            push(key, values, name == b"LPUSH", held, replies)?
        }
        (b"LPOP" | b"RPOP", [_, key]) => match take(key, 1, name == b"LPOP", held)? {
            Ok(Some(values)) => bulk(&values[0], replies)?,
            Ok(None) => missing(*protocol, replies),
            Err(error) => replies.extend(error.as_bytes()),
        },
        (b"LPOP" | b"RPOP", [_, key, count]) => {
            let taken = match parse_number(count, 0..=i64::MAX) {
                Some(count) => take(key, count as usize, name == b"LPOP", held)?,
                None => Err(NOT_A_COUNT),
            };
            match taken {
                Ok(Some(values)) => bulks('*', values.len(), values.iter(), replies)?,
                Ok(None) if *protocol == 2 => replies.extend(b"*-1\r\n"),
                Ok(None) => missing(*protocol, replies),
                Err(error) => replies.extend(error.as_bytes()),
            }
        }
        (b"LLEN", [_, key]) => read_list(key, held, replies, |list, replies| {
            write!(replies, ":{}\r\n", list.len()).ok()
        })?,
        (b"LINDEX", [_, key, position]) => read_list(key, held, replies, |list, replies| {
            match parse_number(position, i64::MIN..=i64::MAX) {
                None if list.len() > 0 => replies.extend(NOT_A_NUMBER.as_bytes()),
                position => match position.and_then(|position| {
                    list.get(from_start(position, list.len()).try_into().ok()?)
                }) {
                    Some(value) => bulk(value, replies)?,
                    None => missing(*protocol, replies),
                },
            }
            Some(())
        })?,
        (b"LRANGE" | b"LTRIM", [_, key, first, last]) => match read_positions(first, last) {
            Some(positions) if name == b"LRANGE" => {
                read_list(key, held, replies, |list, replies| {
                    list.write(find_range(positions, list.len()), replies)
                })?
            }
            Some(positions) => trim(key, positions, held, replies)?,
            None => replies.extend(NOT_A_NUMBER.as_bytes()),
        },
        (b"SADD" | b"SREM", [_, key, names @ ..]) if !names.is_empty() => {
            let mut removed = Vec::new();
            let changed = change_set(key, name == b"SADD", held, |set| {
                if name == b"SADD" {
                    set.reserve(names);
                    return names
                        .iter_mut()
                        .map(|name| usize::from(set.add(name)))
                        .sum();
                }
                removed.extend(names.iter().filter_map(|name| set.remove(name)));
                removed.len()
            })?;
            match changed {
                Ok(count) => write!(replies, ":{}\r\n", count.unwrap_or(0)).ok()?,
                Err(error) => replies.extend(error.as_bytes()),
            }
        }
        (b"SMEMBERS", [_, key]) => read_set(key, held, replies, |set, replies| {
            set.write(set_kind(*protocol), replies)
        })?,
        (b"SISMEMBER", [_, key, member]) => read_set(key, held, replies, |set, replies| {
            write!(replies, ":{}\r\n", i32::from(set.contains(member))).ok()
        })?,
        (b"SCARD", [_, key]) => read_set(key, held, replies, |set, replies| {
            write!(replies, ":{}\r\n", set.len()).ok()
        })?,
        (b"SPOP", [_, key]) => match change_set(key, false, held, |set| set.pop(1))? {
            Ok(Some(names)) => bulk(&names[0], replies)?,
            Ok(None) => missing(*protocol, replies),
            Err(error) => replies.extend(error.as_bytes()),
        },
        (b"SPOP", [_, key, count]) => {
            let popped = match parse_number(count, 0..=i64::MAX) {
                Some(count) => change_set(key, false, held, |set| set.pop(count as usize))?,
                None => Err(NOT_A_COUNT),
            };
            match popped {
                Ok(names) => {
                    let names = names.unwrap_or_default();
                    bulks(set_kind(*protocol), names.len(), names.iter(), replies)?;
                }
                Err(error) => replies.extend(error.as_bytes()),
            }
        }
        (b"SISMEMBER" | b"SPOP", [_, _, _, _, ..]) | (b"ZRANK", [_, _, _, _]) => {
            replies.extend(SYNTAX_ERROR.as_bytes())
        }
        (b"ZREVRANK", [_, _, _, _]) | (b"ZPOPMIN" | b"ZPOPMAX", [_, _, _, _, ..]) => {
            replies.extend(SYNTAX_ERROR.as_bytes())
        }
        (b"SMISMEMBER", [_, key, names @ ..]) if !names.is_empty() => {
            sets::contains_each(key, names, held, replies)?
        }
        (b"SRANDMEMBER", [_, key, options @ ..]) => {
            sets::random_members(key, options, *protocol, held, replies)?
        }
        (b"SMOVE", [_, from, to, member]) => sets::move_member(from, to, member, held, replies)?,
        (b"SINTER" | b"SUNION" | b"SDIFF", [_, sources @ ..]) if !sources.is_empty() => {
            sets::combine(name, None, sources, *protocol, held, replies)?
        }
        (b"SINTERSTORE" | b"SUNIONSTORE" | b"SDIFFSTORE", [_, target, sources @ ..])
            if !sources.is_empty() =>
        {
            sets::combine(name, Some(target), sources, *protocol, held, replies)?
        }
        (b"ZADD", [_, key, words @ ..]) if words.len() > 1 => {
            sorted_set::add(name, key, words, *protocol, held, replies)?
        }
        (b"ZINCRBY", [_, key, pair @ ..]) if pair.len() == 2 => {
            sorted_set::add(name, key, pair, *protocol, held, replies)?
        }
        (b"ZREM", [_, key, names @ ..]) if !names.is_empty() => {
            sorted_set::remove(key, names, held, replies)?
        }
        (b"ZCARD", [_, key]) => sorted_set::count(key, held, replies)?,
        (b"ZSCORE", [_, key, member]) => sorted_set::score(key, member, *protocol, held, replies)?,
        (b"ZRANK" | b"ZREVRANK", [_, key, member]) => {
            sorted_set::rank(key, member, name == b"ZREVRANK", *protocol, held, replies)?
        }
        (b"ZMSCORE", [_, key, names @ ..]) if !names.is_empty() => {
            sorted_set::scores(key, names, *protocol, held, replies)?
        }
        (b"ZPOPMIN" | b"ZPOPMAX", [_, key, count @ ..]) => {
            sorted_set::pop(name, key, count.first(), *protocol, held, replies)?
        }
        (b"ZREMRANGEBYRANK", [_, key, first, last]) => {
            sorted_set::remove_positions(key, first, last, held, replies)?
        }
        (b"ZRANGE" | b"ZRANGEBYSCORE" | b"ZREVRANGE" | b"ZREVRANGEBYSCORE", [_, _, _, _, ..]) => {
            sorted_set::range(name, request, *protocol, held, replies)?
        }
        (b"ZCOUNT", [_, key, least, most]) => {
            sorted_set::count_between(key, least, most, held, replies)?
        }
        (b"ZREMRANGEBYSCORE", [_, key, least, most]) => {
            sorted_set::remove_between(key, least, most, held, replies)?
        }
        (b"SCAN", [_, cursor, options @ ..]) => scan::keys(cursor, options, held, replies)?,
        (b"HSCAN" | b"SSCAN" | b"ZSCAN", [_, key, cursor, options @ ..]) => {
            scan::fields(name, key, cursor, options, held, replies)?
        }
        (b"HINCRBYFLOAT", [_, key, field, step]) => {
            lists::add_float(key, field, step, held, replies)?
        }
        (b"HSTRLEN", [_, key, field]) => lists::value_length(key, field, held, replies)?,
        (b"HRANDFIELD", [_, key, options @ ..]) => {
            lists::pick(key, options, *protocol, held, replies)?
        }
        (b"LSET", [_, key, position, value]) => {
            lists::replace(key, position, value, held, replies)?
        }
        (b"LREM", [_, key, count, value]) => lists::remove(key, count, value, held, replies)?,
        (b"LINSERT", [_, key, side, next_to, value]) => {
            lists::insert(key, side, next_to, value, held, replies)?
        }
        (b"LPOS", [_, key, value, options @ ..]) => {
            lists::find(key, value, options, *protocol, held, replies)?
        }
        (b"LPUSHX" | b"RPUSHX", [_, key, values @ ..]) if !values.is_empty() => {
            lists::push_present(key, values, name == b"LPUSHX", held, replies)?
        }
        (b"LMOVE", [_, source, target, from, to]) => {
            lists::move_value([source, target], [from, to], *protocol, held, replies)?
        }
        (b"RPOPLPUSH", [_, source, target]) => {
            let ends: [&[u8]; 2] = [b"RIGHT", b"LEFT"];
            lists::move_value([source, target], ends, *protocol, held, replies)?
        }
        (b"DEL" | b"UNLINK", [_, _, ..]) => {
            if request.len() > 2 {
                lock_all(request[1..].iter(), held)?;
            }
            let mut deleted = 0;
            for key in &request[1..] {
                let hash = hash_key(key);
                let removed = lock_shard(hash, held)?.remove(hash, key);
                deleted += usize::from(removed.is_some_and(|item| item.is_present()));
            }
            replies.extend(format!(":{deleted}\r\n").into_bytes());
        }
        (b"SET", [_, key, value, options @ ..]) => {
            let options = read_options(options);
            set(key, value, options, *protocol, held, replies)?;
        }
        (b"SETEX" | b"PSETEX", [_, key, time, value]) => {
            let (unit, command) = if name == b"SETEX" {
                (1000, "setex")
            } else {
                (1, "psetex")
            };
            let options = read_expiry(time, unit, now(), 1, command).map(|expiry| SetOptions {
                expiry: Some(expiry),
                ..SetOptions::default()
            });
            set(key, value, options, *protocol, held, replies)?;
        }
        (b"SETNX", [_, key, value]) => {
            let options = SetOptions {
                condition: Some(false),
                reply: SetReply::Number,
                ..SetOptions::default()
            };
            set(key, value, Ok(options), *protocol, held, replies)?;
        }
        (b"MSET", [_, pairs @ ..]) if !pairs.is_empty() && pairs.len() % 2 == 0 => {
            set_all(pairs.as_chunks_mut().0, false, held)?;
            replies.extend(b"+OK\r\n");
        }
        (b"MSETNX", [_, pairs @ ..]) if !pairs.is_empty() && pairs.len() % 2 == 0 => {
            let is_set = set_all(pairs.as_chunks_mut().0, true, held)?;
            write!(replies, ":{}\r\n", i32::from(is_set)).ok()?;
        }
        (b"GETSET", [_, key, value]) => {
            let options = SetOptions {
                reply: SetReply::Before,
                ..SetOptions::default()
            };
            set(key, value, Ok(options), *protocol, held, replies)?;
        }
        (b"GETEX", [_, key, options @ ..]) => {
            strings::get_and_expire(key, options, *protocol, held, replies)?
        }
        (b"STRLEN", [_, key]) => strings::length(key, held, replies)?,
        (b"APPEND", [_, key, added]) => strings::append(key, added, held, replies)?,
        (b"INCRBYFLOAT", [_, key, step]) => strings::add_float(key, step, held, replies)?,
        (b"GETRANGE", [_, key, first, last]) => strings::part(key, first, last, held, replies)?,
        (b"SETRANGE", [_, key, position, added]) => {
            strings::write_at(key, position, added, held, replies)?
        }
        (b"GETDEL", [_, key]) => get_and_remove(key, *protocol, held, replies)?,
        (b"TYPE", [_, key]) => {
            let hash = hash_key(key);
            let shard = lock_shard(hash, held)?;
            let kind = shard
                .get(hash, key)
                .map_or("none", |item| item.value.kind());
            write!(replies, "+{kind}\r\n").ok()?;
        }
        (b"PERSIST", [_, key]) => {
            let hash = hash_key(key);
            let mut shard = lock_shard(hash, held)?;
            let item = shard.get(hash, key);
            let expires = item.is_some_and(|item| item.expiry != NEVER);
            let changed = expires && shard.expire(hash, key, NEVER);
            write!(replies, ":{}\r\n", i32::from(changed)).ok()?;
        }
        (b"EXPIRE" | b"PEXPIRE" | b"EXPIREAT" | b"PEXPIREAT", [_, _, _, option, ..]) => {
            let text = option.split(|byte| *byte == 0).next()?;
            let last = text.iter().rposition(|byte| !b"\r\n".contains(byte));
            replies.extend(b"-ERR Unsupported option ");
            replies.extend(shorten(text, last.map_or(0, |last| last + 1)));
            replies.extend(b"\r\n");
        }
        (b"EXPIRE" | b"PEXPIRE", [_, key, time]) => match read_new_expiry(name, time) {
            Ok(expiry) => {
                let hash = hash_key(key);
                let found = i32::from(lock_shard(hash, held)?.expire(hash, key, expiry));
                replies.extend(format!(":{found}\r\n").into_bytes());
            }
            Err(error) => replies.extend(error.into_bytes()),
        },
        (b"TTL" | b"PTTL", [_, key]) => {
            let hash = hash_key(key);
            let left = match lock_shard(hash, held)?
                .get(hash, key)
                .map(|item| item.expiry)
            {
                Some(NEVER) => -1,
                Some(expiry) if name == b"PTTL" => (expiry - now()).max(0),
                Some(expiry) => (expiry - now()).saturating_add(500) / 1000,
                None => -2,
            };
            replies.extend(format!(":{left}\r\n").into_bytes());
        }
        (b"EXPIREAT" | b"PEXPIREAT", [_, key, time]) => {
            keys::expire_at(name, key, time, held, replies)?
        }
        (b"EXPIRETIME" | b"PEXPIRETIME", [_, key]) => keys::expiry_time(name, key, held, replies)?,
        (b"RENAME" | b"RENAMENX", [_, from, to]) => {
            keys::rename(from, to, name == b"RENAMENX", held, replies)?
        }
        (b"COPY", [_, from, to, options @ ..]) => keys::copy(from, to, options, held, replies)?,
        (b"KEYS", [_, pattern]) => keys::find(pattern, held, replies)?,
        (b"DBSIZE", [_]) => keys::count(held, replies)?,
        (b"RANDOMKEY", [_]) => keys::choose(*protocol, held, replies)?,
        (b"FLUSHALL" | b"FLUSHDB", [_, options @ ..]) => keys::remove_all(options, held, replies)?,
        (
            b"PING" | b"ECHO" | b"GET" | b"MGET" | b"EXISTS" | b"SET" | b"DEL" | b"INCR" | b"DECR"
            | b"INCRBY" | b"DECRBY" | b"EXPIRE" | b"TTL" | b"MULTI" | b"HSET" | b"HGET" | b"HMGET"
            | b"HGETALL" | b"HDEL" | b"HEXISTS" | b"HLEN" | b"HINCRBY" | b"HMSET" | b"HSETNX"
            | b"HKEYS" | b"HVALS" | b"SETEX" | b"CLIENT" | b"LPUSH" | b"RPUSH" | b"LPOP" | b"RPOP"
            | b"LLEN" | b"LRANGE" | b"LINDEX" | b"LTRIM" | b"SADD" | b"SREM" | b"SMEMBERS"
            | b"SISMEMBER" | b"SCARD" | b"SPOP" | b"ZADD" | b"ZREM" | b"ZSCORE" | b"ZCARD"
            | b"ZINCRBY" | b"ZRANK" | b"ZRANGE" | b"ZRANGEBYSCORE" | b"ZREVRANGE" | b"ZCOUNT"
            | b"ZREMRANGEBYSCORE" | b"MSET" | b"SETNX" | b"GETDEL" | b"PEXPIRE" | b"PTTL"
            | b"PERSIST" | b"TYPE" | b"UNLINK" | b"DISCARD" | b"WATCH" | b"UNWATCH" | b"SCAN"
            | b"HSCAN" | b"SELECT" | b"ZREVRANK" | b"ZMSCORE" | b"ZPOPMIN" | b"ZPOPMAX"
            | b"ZREVRANGEBYSCORE" | b"ZREMRANGEBYRANK" | b"ZSCAN" | b"EXPIREAT" | b"PEXPIREAT"
            | b"EXPIRETIME" | b"PEXPIRETIME" | b"RENAME" | b"RENAMENX" | b"COPY" | b"TOUCH"
            | b"RANDOMKEY" | b"DBSIZE" | b"KEYS" | b"APPEND" | b"STRLEN" | b"GETEX" | b"GETSET"
            | b"MSETNX" | b"PSETEX" | b"INCRBYFLOAT" | b"GETRANGE" | b"SETRANGE" | b"SMISMEMBER"
            | b"SRANDMEMBER" | b"SMOVE" | b"SINTER" | b"SUNION" | b"SDIFF" | b"SINTERSTORE"
            | b"SUNIONSTORE" | b"SDIFFSTORE" | b"SSCAN" | b"HINCRBYFLOAT" | b"HSTRLEN"
            | b"HRANDFIELD" | b"LSET" | b"LREM" | b"LINSERT" | b"LPOS" | b"LPUSHX" | b"RPUSHX"
            | b"LMOVE" | b"RPOPLPUSH",
            _,
        ) => {
            replies.extend(b"-ERR wrong number of arguments for '");
            replies.extend(name.to_ascii_lowercase());
            replies.extend(b"' command\r\n");
        }
        _ => replies.extend(unknown_command(&request[0], &request[1..])),
    }
    Some(())
}

fn info(sections: &[Key], protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let persistence = |section: &Key| section.eq_ignore_ascii_case(b"persistence");
    let text = if sections.is_empty() || sections.iter().any(persistence) {
        "# Persistence\r\nloading:0\r\n"
    } else {
        ""
    };
    if protocol == 3 {
        let text = format!("txt:{text}");
        replies.extend(format!("={}\r\n{text}\r\n", text.len()).into_bytes());
    } else {
        bulk(text.as_bytes(), replies)?;
    }
    Some(())
}

fn get(
    name: &[u8],
    key: &[u8],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let hash = hash_key(key);
    match lock_shard(hash, held)?
        .get(hash, key)
        .map(|item| &item.value)
    {
        Some(Value::Text(text)) => bulk(text, replies)?,
        Some(Value::Group(_)) if name == b"GET" => replies.extend(WRONG_TYPE.as_bytes()),
        _ => missing(protocol, replies),
    }
    Some(())
}

fn read_hash(
    name: &[u8],
    request: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let hash = hash_key(&request[1]);
    let shard = lock_shard(hash, held)?;
    let item = shard.get(hash, &request[1]);
    let fields = match item.map(|item| item.value.group()) {
        Some(Ok(Group::Hash(hash))) => Some(hash),
        Some(_) => {
            replies.extend(WRONG_TYPE.as_bytes());
            return Some(());
        }
        None => None,
    };
    let count = fields.map_or(0, Hash::len);
    let find = |field: &Key| fields.and_then(|fields| fields.get(field));
    match name {
        b"HLEN" => write!(replies, ":{count}\r\n").ok()?,
        b"HEXISTS" => {
            let found = i32::from(find(&request[2]).is_some());
            write!(replies, ":{found}\r\n").ok()?;
        }
        b"HGETALL" => {
            if protocol == 3 {
                write!(replies, "%{count}\r\n").ok()?;
            } else {
                write!(replies, "*{}\r\n", count * 2).ok()?;
            }
            fields.map_or(Some(()), |fields| {
                fields.visit(|field, value| {
                    bulk(field, replies)?;
                    bulk(value, replies)
                })
            })?;
        }
        b"HKEYS" | b"HVALS" => {
            write!(replies, "*{count}\r\n").ok()?;
            fields.map_or(Some(()), |fields| {
                fields.visit(|field, value| {
                    bulk(if name == b"HKEYS" { field } else { value }, replies)
                })
            })?;
        }
        _ => {
            if name == b"HMGET" {
                write!(replies, "*{}\r\n", request.len() - 2).ok()?;
            }
            for field in &request[2..] {
                match find(field) {
                    Some(value) => bulk(value, replies)?,
                    None => missing(protocol, replies),
                }
            }
        }
    }
    Some(())
}

fn read_list(
    key: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
    read: impl FnOnce(&List, &mut Vec<u8>) -> Option<()>,
) -> Option<()> {
    let hash = hash_key(key);
    let shard = lock_shard(hash, held)?;
    match shard.get(hash, key).map(|item| item.value.group()) {
        Some(Ok(Group::List(list))) => read(list, replies),
        Some(_) => {
            replies.extend(WRONG_TYPE.as_bytes());
            Some(())
        }
        None => read(&List::default(), replies),
    }
}

fn read_set(
    key: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
    read: impl FnOnce(&Set, &mut Vec<u8>) -> Option<()>,
) -> Option<()> {
    let hash = hash_key(key);
    let shard = lock_shard(hash, held)?;
    match shard.get(hash, key).map(|item| item.value.group()) {
        Some(Ok(Group::Set(set))) => read(set, replies),
        Some(_) => {
            replies.extend(WRONG_TYPE.as_bytes());
            Some(())
        }
        None => read(&Set::default(), replies),
    }
}

fn change_group<T>(
    key: &[u8],
    new: Option<fn() -> Group>,
    held: &mut Locks,
    change: impl FnOnce(&mut Group) -> Outcome<(T, bool)>,
) -> Option<Outcome<Option<T>>> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let mut removed = None;
    if shard.get(hash, key).is_none() {
        let Some(new) = new else {
            return Some(Ok(None));
        };
        removed = shard.insert(hash, key.into(), Value::Group(Box::new(new())), NEVER);
    }
    let position = shard.find(hash, key)?;
    let item = &mut shard.rows.items[position];
    let memory = item.memory();
    let Value::Group(group) = &mut item.value else {
        return Some(Err(WRONG_TYPE));
    };
    let before = group.len();
    let changed = change(group);
    let after = group.len();
    change_stored(memory, item.memory());
    if after == 0 {
        removed = Some(shard.remove_at(position));
    } else if before != after || matches!(changed, Ok((_, true))) {
        shard.mark_changed(key);
    }
    drop(shard);
    drop(removed);
    Some(changed.map(|(result, _)| Some(result)))
}

fn change_hash(
    key: &[u8],
    create: bool,
    held: &mut Locks,
    replies: &mut Vec<u8>,
    change: impl FnOnce(&mut Hash) -> Outcome<Option<i64>>,
) -> Option<()> {
    let new = create.then_some((|| Group::Hash(Hash::default())) as fn() -> Group);
    let changed = change_group(key, new, held, |group| match group {
        Group::Hash(hash) => Ok((change(hash)?, create)),
        _ => Err(WRONG_TYPE),
    })?;
    match changed.map(|number| number.unwrap_or(Some(0))) {
        Ok(Some(number)) => write!(replies, ":{number}\r\n").ok()?,
        Ok(None) => replies.extend(b"+OK\r\n"),
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

fn change_list<T>(
    key: &[u8],
    create: bool,
    held: &mut Locks,
    change: impl FnOnce(&mut List) -> T,
) -> Option<Outcome<Option<T>>> {
    let new = create.then_some((|| Group::List(List::default())) as fn() -> Group);
    change_group(key, new, held, |group| match group {
        Group::List(list) => Ok((change(list), false)),
        _ => Err(WRONG_TYPE),
    })
}

fn change_set<T>(
    key: &[u8],
    create: bool,
    held: &mut Locks,
    change: impl FnOnce(&mut Set) -> T,
) -> Option<Outcome<Option<T>>> {
    let new = create.then_some((|| Group::Set(Set::default())) as fn() -> Group);
    change_group(key, new, held, |group| match group {
        Group::Set(set) => Ok((change(set), false)),
        _ => Err(WRONG_TYPE),
    })
}

fn push(
    key: &[u8],
    values: &mut [Key],
    in_front: bool,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let pushed = change_list(key, true, held, |list| {
        list.push(values, in_front);
        list.len()
    })?;
    match pushed {
        Ok(length) => write!(replies, ":{}\r\n", length?).ok()?,
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

fn take(
    key: &[u8],
    count: usize,
    in_front: bool,
    held: &mut Locks,
) -> Option<Outcome<Option<Vec<Key>>>> {
    change_list(key, false, held, |list| {
        let length = list.len();
        let count = count.min(length);
        if in_front {
            return list.take(0..count);
        }
        let mut taken = list.take(length - count..length);
        taken.reverse();
        taken
    })
}

fn trim(key: &[u8], positions: (i64, i64), held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let trimmed = change_list(key, false, held, |list| {
        let length = list.len();
        let kept = find_range(positions, length);
        (list.take(kept.end..length), list.take(0..kept.start))
    })?;
    let reply = trimmed.map_or_else(|error| error, |_| "+OK\r\n");
    replies.extend(reply.as_bytes());
    Some(())
}

fn read_positions(first: &[u8], last: &[u8]) -> Option<(i64, i64)> {
    let first = parse_number(first, i64::MIN..=i64::MAX)?;
    let last = parse_number(last, i64::MIN..=i64::MAX)?;
    Some((first, last))
}

fn from_start(position: i64, length: usize) -> i64 {
    if position < 0 {
        position + length as i64
    } else {
        position
    }
}

fn find_range((first, last): (i64, i64), length: usize) -> Range<usize> {
    let limit = length as i64;
    let start = from_start(first, length).clamp(0, limit);
    let end = from_start(last, length).saturating_add(1);
    start as usize..end.clamp(start, limit) as usize
}

fn set_kind(protocol: i64) -> char {
    if protocol == 3 { '~' } else { '*' }
}

fn missing(protocol: i64, replies: &mut Vec<u8>) {
    let reply: &[u8] = if protocol == 3 { b"_\r\n" } else { b"$-1\r\n" };
    replies.extend(reply);
}

fn set(
    key: &mut Key,
    value: &mut Key,
    options: std::result::Result<SetOptions, String>,
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match options {
        Ok(options) => {
            let hash = hash_key(key);
            let mut shard = lock_shard(hash, held)?;
            let shows_before = options.reply == SetReply::Before;
            let reads = options.keeps_expiry || options.condition.is_some() || shows_before;
            let before = if reads { shard.get(hash, key) } else { None };
            if shows_before {
                match before.map(|item| &item.value) {
                    Some(Value::Text(text)) => bulk(text, replies)?,
                    Some(Value::Group(_)) => {
                        replies.extend(WRONG_TYPE.as_bytes());
                        return Some(());
                    }
                    None => missing(protocol, replies),
                }
            }
            let is_present = before.is_some();
            let is_set = options.condition.is_none_or(|wanted| wanted == is_present);
            if is_set {
                let kept = before.filter(|_| options.keeps_expiry);
                let expiry = options.expiry.or(kept.map(|item| item.expiry));
                let value = Value::Text(mem::take(value));
                let replaced = shard.insert(hash, mem::take(key), value, expiry.unwrap_or(NEVER));
                drop(shard);
                drop(replaced);
            }
            match options.reply {
                SetReply::Before => {}
                SetReply::Number => write!(replies, ":{}\r\n", i32::from(is_set)).ok()?,
                SetReply::Status if is_set => replies.extend(b"+OK\r\n"),
                SetReply::Status => missing(protocol, replies),
            }
        }
        Err(error) => replies.extend(error.into_bytes()),
    }
    Some(())
}

fn lock_all(keys: impl Iterator<Item = impl AsRef<[u8]>>, held: &mut Locks) -> Option<()> {
    let shards = keys.map(|key| find_shard(hash_key(key.as_ref())));
    keys::lock(shards, held)
}

fn set_all(pairs: &mut [[Key; 2]], only_new: bool, held: &mut Locks) -> Option<bool> {
    lock_all(pairs.iter().map(|[key, _]| key), held)?;
    for [key, _] in pairs.iter().filter(|_| only_new) {
        let hash = hash_key(key);
        if lock_shard(hash, held)?.get(hash, key).is_some() {
            return Some(false);
        }
    }
    for [key, value] in pairs {
        let hash = hash_key(key);
        let value = Value::Text(mem::take(value));
        lock_shard(hash, held)?.insert(hash, mem::take(key), value, NEVER);
    }
    Some(true)
}

fn get_and_remove(
    key: &[u8],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    match shard.get(hash, key).map(|item| &item.value) {
        Some(Value::Text(text)) => {
            bulk(text, replies)?;
            let removed = shard.remove(hash, key);
            drop(shard);
            drop(removed);
        }
        Some(Value::Group(_)) => replies.extend(WRONG_TYPE.as_bytes()),
        None => missing(protocol, replies),
    }
    Some(())
}

fn read_options(options: &[Key]) -> std::result::Result<SetOptions, String> {
    let mut time = None;
    let mut condition = None;
    let mut keeps_expiry = false;
    let mut reply = SetReply::Status;
    let mut rest = options.iter();
    while let Some(option) = rest.next() {
        let option = option.to_ascii_uppercase();
        let agrees = match option.as_slice() {
            b"NX" | b"XX" => {
                let present = option == b"XX";
                condition
                    .replace(present)
                    .is_none_or(|before| before == present)
            }
            b"EX" | b"PX" => {
                let unit = if option == b"EX" { 1000 } else { 1 };
                let before = time.replace((rest.next(), unit));
                before.is_none_or(|(_, before)| before == unit)
            }
            b"KEEPTTL" => {
                keeps_expiry = true;
                true
            }
            b"GET" => {
                reply = SetReply::Before;
                true
            }
            _ => false,
        };
        if !agrees || matches!(time, Some((None, _))) || keeps_expiry && time.is_some() {
            return Err(SYNTAX_ERROR.into());
        }
    }
    let expiry = match time {
        Some((Some(time), unit)) => Some(read_expiry(time, unit, now(), 1, "set")?),
        _ => None,
    };
    Ok(SetOptions {
        expiry,
        keeps_expiry,
        condition,
        reply,
    })
}

fn read_new_expiry(name: &[u8], time: &[u8]) -> std::result::Result<i64, String> {
    let (unit, command) = if name == b"EXPIRE" {
        (1000, "expire")
    } else {
        (1, "pexpire")
    };
    read_expiry(time, unit, now(), i64::MIN, command)
}

fn read_expiry(
    time: &[u8],
    unit: i64,
    start: i64,
    least: i64,
    command: &str,
) -> std::result::Result<i64, String> {
    let time = parse_number(time, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
    let expiry = time
        .checked_mul(unit)
        .and_then(|time| time.checked_add(start));
    expiry
        .filter(|_| time >= least)
        .ok_or_else(|| format!("-ERR invalid expire time in '{command}' command\r\n"))
}

fn add(key: &mut Key, step: i64, held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let (before, expiry) = match shard.get(hash, key).map(|item| (&item.value, item.expiry)) {
        Some((Value::Text(text), expiry)) => (Some(text), expiry),
        Some((Value::Group(_), _)) => {
            replies.extend(WRONG_TYPE.as_bytes());
            return Some(());
        }
        None => (None, NEVER),
    };
    match add_step(before.map(Deref::deref), step, NOT_A_NUMBER) {
        Ok(sum) => {
            let text = sum.to_string().into_bytes();
            shard.insert(hash, mem::take(key), Value::Text(text.into()), expiry);
            replies.extend(format!(":{sum}\r\n").into_bytes());
        }
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

fn add_step(
    before: Option<&[u8]>,
    step: i64,
    not_a_number: &'static str,
) -> std::result::Result<i64, &'static str> {
    let number = match before {
        Some(text) => parse_number(text, i64::MIN..=i64::MAX).ok_or(not_a_number)?,
        None => 0,
    };
    let sum = number.checked_add(step);
    sum.ok_or("-ERR increment or decrement would overflow\r\n")
}

fn check_before_login(name: &[u8], request: &[Key]) -> std::result::Result<(), Vec<u8>> {
    match (name, request) {
        (b"QUIT", _) => Ok(()),
        (b"AUTH", [_, login @ ..]) => Ok(check_login(login)?),
        (b"HELLO", [_, version, options @ ..]) => {
            let (_, has_login) = read_hello(version, options)?;
            has_login.then_some(()).ok_or(HELLO_NO_LOGIN.into())
        }
        (b"HELLO", _) => Err(HELLO_NO_LOGIN.into()),
        (b"EXEC", _) => Err(EXEC_NO_LOGIN.into()),
        _ => Err(NO_LOGIN.into()),
    }
}

fn check_login(login: &[Key]) -> std::result::Result<(), &'static str> {
    let password = PASSWORD.get();
    let (user, given) = match login {
        [] => return Err("-ERR wrong number of arguments for 'auth' command\r\n"),
        [_] if password.is_none() => return Err(NO_PASSWORD),
        [given] => (b"default".as_slice(), given),
        [user, given] => (&**user, given),
        _ => return Err(SYNTAX_ERROR),
    };
    let is_right = password.is_none_or(|password| is_same(password, given));
    (is_right && user == b"default")
        .then_some(())
        .ok_or(WRONG_LOGIN)
}

fn is_same(password: &[u8], given: &[u8]) -> bool {
    let mut difference = password.len() ^ given.len();
    for (byte, expected) in given.iter().zip(password.iter().cycle()) {
        difference = black_box(difference | usize::from(byte ^ expected));
    }
    difference == 0
}

fn select(number: &[u8]) -> &'static str {
    match parse_number(number, i64::MIN..=i64::MAX) {
        Some(0) => "+OK\r\n",
        Some(-2147483648..=2147483647) => "-ERR DB index is out of range\r\n",
        Some(_) => "-ERR value is out of range, value must between -2147483648 and 2147483647\r\n",
        None => NOT_A_NUMBER,
    }
}

fn read_hello(version: &[u8], options: &[Key]) -> std::result::Result<(i64, bool), Vec<u8>> {
    let version = parse_number(version, i64::MIN..=i64::MAX)
        .ok_or("-ERR Protocol version is not an integer or out of range\r\n")?;
    if !(2..=3).contains(&version) {
        return Err("-NOPROTO unsupported protocol version\r\n".into());
    }
    let mut login = None;
    let mut rest = options.iter();
    while let Some(option) = rest.next() {
        if rest.len() > 1 && option.eq_ignore_ascii_case(b"AUTH") {
            login = rest.as_slice().get(..2);
            rest.nth(1);
            continue;
        }
        let name = rest.next();
        match name.filter(|_| option.eq_ignore_ascii_case(b"SETNAME")) {
            Some(name) => check_client_name(name)?,
            None => {
                let shown = shorten(option, option.len());
                return Err([b"-ERR Syntax error in HELLO option '", &*shown, b"'\r\n"].concat());
            }
        }
    }
    login.map_or(Ok(()), check_login)?;
    Ok((version, login.is_some()))
}

fn check_client(subcommand: &[u8], arguments: &[Key]) -> std::result::Result<(), Vec<u8>> {
    if !subcommand.eq_ignore_ascii_case(b"SETNAME") {
        let shown = shorten(subcommand, ERROR_LIMIT);
        let end = b"'. Try CLIENT HELP.\r\n";
        return Err([b"-ERR unknown subcommand '", &*shown, end].concat());
    }
    match arguments {
        [name] => Ok(check_client_name(name)?),
        _ => Err("-ERR wrong number of arguments for 'client|setname' command\r\n".into()),
    }
}

fn check_client_name(name: &[u8]) -> std::result::Result<(), &'static str> {
    if name.iter().all(u8::is_ascii_graphic) {
        Ok(())
    } else {
        Err("-ERR Client names cannot contain spaces, newlines or special characters.\r\n")
    }
}

fn describe_server(protocol: i64) -> Vec<u8> {
    let version = env!("CARGO_PKG_VERSION");
    let start = if protocol == 3 { "%3" } else { "*6" };
    let fields = [
        start,
        "$6\r\nserver\r\n$7\r\nhotkeep",
        &format!("$7\r\nversion\r\n${}\r\n{version}", version.len()),
        &format!("$5\r\nproto\r\n:{protocol}\r\n"),
    ];
    fields.join("\r\n").into_bytes()
}

fn unknown_command(name: &[u8], arguments: &[Key]) -> Vec<u8> {
    let mut beginning = Vec::new();
    for argument in arguments {
        if beginning.len() >= ERROR_LIMIT {
            break;
        }
        let shown = shorten(argument, ERROR_LIMIT - beginning.len());
        beginning.extend([b"'", shown.as_slice(), b"' "].concat());
    }
    [
        b"-ERR unknown command '".as_slice(),
        &shorten(name, ERROR_LIMIT),
        b"', with args beginning with: ",
        &beginning,
        b"\r\n",
    ]
    .concat()
}

fn shorten(bytes: &[u8], limit: usize) -> Vec<u8> {
    let bytes = bytes.iter().take(limit).take_while(|byte| **byte != 0);
    bytes
        .map(|byte| match byte {
            b'\r' | b'\n' => b' ',
            _ => *byte,
        })
        .collect()
}

fn bulk(bytes: &[u8], replies: &mut Vec<u8>) -> Option<()> {
    replies.reserve(bytes.len() + BULK_EXTRA);
    replies.push(b'$');
    replies.extend(bytes.len().format_into(&mut NumBuffer::new()).as_bytes());
    replies.extend(b"\r\n");
    replies.extend(bytes);
    replies.extend(b"\r\n");
    Some(())
}

fn bulks(
    kind: char,
    count: usize,
    values: impl Iterator<Item = impl AsRef<[u8]>>,
    replies: &mut Vec<u8>,
) -> Option<()> {
    write!(replies, "{kind}{count}\r\n").ok()?;
    for value in values {
        bulk(value.as_ref(), replies)?;
    }
    Some(())
}
