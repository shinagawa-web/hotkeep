use std::cell::RefCell;
use std::mem;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use crate::{
    Key, Locks, NEVER, SHARDS, channels, commands, copies, counts, hash_key, lock_shard,
    parse_number,
};

const LETTERS: &[u8] = b"g$lshzxetdpnKEm";
const ALL: u32 = (1 << 11) - 1;
const WRONG_LETTER: &str = "Invalid event class character. Use 'Ag$lshzxeKEtmdnp'.";
pub const EXPIRED: Told = (b'x', "expired");
pub const ENDED_FIELDS: Told = (b'h', "hexpired");
pub const DELETED: Told = (b'g', "del");
const RESTORED: Told = (b'g', "restore");
const EXPIRY_WORDS: [&[u8]; 4] = [b"EX", b"PX", b"EXAT", b"PXAT"];
const OF_STORED: &[&[u8]] = &[
    b"BITOP",
    b"DEL",
    b"DELEX",
    b"DELIFEQ",
    b"GEORADIUS",
    b"GEORADIUSBYMEMBER",
    b"GEOSEARCHSTORE",
    b"GETDEL",
    b"MIGRATE",
    b"RESTORE",
    b"RESTORE-ASKING",
    b"SDIFFSTORE",
    b"SINTERSTORE",
    b"SORT",
    b"SUNIONSTORE",
    b"UNLINK",
    b"ZDIFFSTORE",
    b"ZINTERSTORE",
    b"ZRANGESTORE",
    b"ZUNIONSTORE",
];
const READ_FIRST: [&[u8]; 4] = [b"COPY", b"GEORADIUS", b"GEORADIUSBYMEMBER", b"SORT"];

// The names of commands, and what is told about the keys they change.
const EVENTS: &[(&[&[u8]], u8, &str)] = &[
    (
        &[
            b"BITOP", b"GETSET", b"MSET", b"MSETEX", b"MSETNX", b"PSETEX", b"SET", b"SETEX",
            b"SETNX",
        ],
        b'$',
        "set",
    ),
    (&[b"APPEND"], b'$', "append"),
    (&[b"SETRANGE"], b'$', "setrange"),
    (
        &[b"DECR", b"DECRBY", b"INCR", b"INCRBY", b"INCREX"],
        b'$',
        "incrby",
    ),
    (&[b"INCRBYFLOAT"], b'$', "incrbyfloat"),
    (&[b"BITFIELD", b"SETBIT"], b'$', "setbit"),
    (&[b"PFADD", b"PFMERGE"], b'$', "pfadd"),
    (
        &[b"EXPIRE", b"EXPIREAT", b"GETEX", b"PEXPIRE", b"PEXPIREAT"],
        b'g',
        "expire",
    ),
    (&[b"PERSIST"], b'g', "persist"),
    (&[b"RESTORE", b"RESTORE-ASKING"], b'g', "restore"),
    (&[b"LPUSH", b"LPUSHX"], b'l', "lpush"),
    (&[b"RPUSH", b"RPUSHX"], b'l', "rpush"),
    (&[b"LINSERT"], b'l', "linsert"),
    (&[b"LSET"], b'l', "lset"),
    (&[b"LREM"], b'l', "lrem"),
    (&[b"LTRIM"], b'l', "ltrim"),
    (&[b"BLMPOP", b"BLPOP", b"LMPOP", b"LPOP"], b'l', "lpop"),
    (&[b"BRPOP", b"RPOP"], b'l', "rpop"),
    (&[b"SORT"], b'l', "sortstore"),
    (&[b"SADD"], b's', "sadd"),
    (&[b"SREM"], b's', "srem"),
    (&[b"SPOP"], b's', "spop"),
    (&[b"SDIFFSTORE"], b's', "sdiffstore"),
    (&[b"SINTERSTORE"], b's', "sinterstore"),
    (&[b"SUNIONSTORE"], b's', "sunionstore"),
    (&[b"GEOADD", b"ZADD"], b'z', "zadd"),
    (&[b"ZINCRBY"], b'z', "zincr"),
    (&[b"ZREM"], b'z', "zrem"),
    (
        &[b"BZMPOP", b"BZPOPMIN", b"ZMPOP", b"ZPOPMIN"],
        b'z',
        "zpopmin",
    ),
    (&[b"BZPOPMAX", b"ZPOPMAX"], b'z', "zpopmax"),
    (&[b"ZRANGESTORE"], b'z', "zrangestore"),
    (&[b"ZDIFFSTORE"], b'z', "zdiffstore"),
    (&[b"ZINTERSTORE"], b'z', "zinterstore"),
    (&[b"ZUNIONSTORE"], b'z', "zunionstore"),
    (&[b"ZREMRANGEBYLEX"], b'z', "zremrangebylex"),
    (&[b"ZREMRANGEBYRANK"], b'z', "zremrangebyrank"),
    (&[b"ZREMRANGEBYSCORE"], b'z', "zremrangebyscore"),
    (
        &[b"GEORADIUS", b"GEORADIUSBYMEMBER"],
        b'z',
        "georadiusstore",
    ),
    (&[b"GEOSEARCHSTORE"], b'z', "geosearchstore"),
    (&[b"HMSET", b"HSET", b"HSETEX", b"HSETNX"], b'h', "hset"),
    (&[b"HINCRBY"], b'h', "hincrby"),
    (&[b"HINCRBYFLOAT"], b'h', "hincrbyfloat"),
    (&[b"HDEL", b"HGETDEL"], b'h', "hdel"),
    (
        &[
            b"HEXPIRE",
            b"HEXPIREAT",
            b"HGETEX",
            b"HPEXPIRE",
            b"HPEXPIREAT",
        ],
        b'h',
        "hexpire",
    ),
    (&[b"HPERSIST"], b'h', "hpersist"),
    (&[b"PHSET"], b'p', "phset"),
    (&[b"PHMSET"], b'p', "phmset"),
    (&[b"PHDEL"], b'p', "phdel"),
    (&[b"PHPATHDEL"], b'p', "phpathdel"),
    (&[b"XADD"], b't', "xadd"),
    (&[b"XACKDEL", b"XDEL", b"XDELEX"], b't', "xdel"),
    (&[b"XSETID"], b't', "xsetid"),
    (&[b"XTRIM"], b't', "xtrim"),
    (&[b"CREATE"], b't', "xgroup-create"),
    (&[b"CREATECONSUMER"], b't', "xgroup-createconsumer"),
    (&[b"DELCONSUMER"], b't', "xgroup-delconsumer"),
    (&[b"DESTROY"], b't', "xgroup-destroy"),
    (&[b"SETID"], b't', "xgroup-setid"),
];

pub type Told = (u8, &'static str);

static CHOSEN: AtomicU32 = AtomicU32::new(0);

thread_local! {
    static NOTES: RefCell<Option<Notes>> = const { RefCell::new(None) };
}

#[derive(Default)]
struct Notes {
    list: Vec<Note>,
    added: Option<&'static str>,
    had_ended_fields: bool,
}

struct Note {
    database: usize,
    key: Key,
    is_new: bool,
    is_removed: bool,
    was_removed: bool,
    added: Option<&'static str>,
    had_ended_fields: bool,
}

enum Plan {
    Each(Option<Told>, Option<Told>),
    Two([(Key, Told); 2]),
    Put(Option<(Key, &'static str)>, &'static str),
}

pub struct Watch {
    outer: Option<Notes>,
    plan: Plan,
    only_deletes: bool,
    database: usize,
    absent: Vec<Key>,
    reads_first: bool,
    misses: u64,
}

fn mark(letter: u8) -> u32 {
    let places = LETTERS.iter().zip(0..);
    places
        .filter(|(known, _)| **known == letter)
        .map(|(_, place)| 1 << place)
        .sum()
}

pub fn read(text: &[u8]) -> Result<u32, &'static str> {
    text.iter().try_fold(0, |chosen, letter| {
        let found = if *letter == b'A' { ALL } else { mark(*letter) };
        (found > 0).then_some(chosen | found).ok_or(WRONG_LETTER)
    })
}

pub fn choose(chosen: u32) {
    CHOSEN.store(chosen, Relaxed);
}

pub fn show() -> String {
    let chosen = CHOSEN.load(Relaxed);
    let has_all = chosen & ALL == ALL;
    let letters = LETTERS.iter().filter(|letter| {
        let mark = mark(**letter);
        chosen & mark != 0 && !(has_all && mark & ALL != 0)
    });
    let start = has_all.then_some(&b'A').into_iter();
    start.chain(letters).copied().map(char::from).collect()
}

#[inline(always)]
pub fn is_on() -> bool {
    CHOSEN.load(Relaxed) != 0
}

pub fn tell((letter, event): Told, database: usize, key: &[u8]) {
    let chosen = CHOSEN.load(Relaxed);
    if chosen & mark(letter) == 0 {
        return;
    }
    let database = database.to_string();
    let event = event.as_bytes();
    let kinds = [
        (b'K', &b"__keyspace@"[..], key, event),
        (b'E', &b"__keyevent@"[..], event, key),
    ];
    for (kind, start, end, text) in kinds {
        if chosen & mark(kind) != 0 {
            let channel = [start, database.as_bytes(), b"__:", end].concat();
            channels::publish(&channel, text, &mut Vec::new());
        }
    }
}

fn change_note(table: usize, key: &[u8], change: impl FnOnce(&mut Note)) {
    let database = table / SHARDS;
    if !is_on() || copies::is_beside(database) {
        return;
    }
    NOTES.with_borrow_mut(|notes| {
        let Some(notes) = notes else {
            return;
        };
        let is_known = |note: &Note| note.database == database && *note.key == *key;
        let place = notes.list.iter().position(is_known);
        let place = place.unwrap_or_else(|| {
            notes.list.push(Note {
                database,
                key: key.into(),
                is_new: false,
                is_removed: false,
                was_removed: false,
                added: None,
                had_ended_fields: false,
            });
            notes.list.len() - 1
        });
        let note = &mut notes.list[place];
        note.added = notes.added.take().or(note.added);
        note.had_ended_fields |= mem::take(&mut notes.had_ended_fields);
        change(note);
    });
}

pub fn note_change(table: usize, key: &[u8]) {
    change_note(table, key, |note| note.is_removed = false);
}

pub fn note_told(database: usize, key: &[u8]) {
    change_note(database * SHARDS, key, |_| {});
}

pub fn note_new(table: usize, key: &[u8]) {
    change_note(table, key, |note| note.is_new = !note.was_removed);
}

pub fn note_removed(table: usize, key: &[u8]) {
    change_note(table, key, |note| {
        note.is_removed = true;
        note.was_removed = true;
    });
}

// The next key that is noted has this event too.
pub fn add(event: &'static str) {
    NOTES.with_borrow_mut(|notes| {
        if let Some(notes) = notes {
            notes.added = Some(event);
        }
    });
}

pub fn add_ended_fields() {
    NOTES.with_borrow_mut(|notes| {
        if let Some(notes) = notes {
            notes.had_ended_fields = true;
        }
    });
}

// A key that left by itself has its own event, whatever the command was.
pub fn tell_ended(told: Told, table: usize, key: &[u8]) {
    let database = table / SHARDS;
    if !is_on() || copies::is_beside(database) {
        return;
    }
    NOTES.with_borrow_mut(|notes| {
        let lists = notes.iter_mut().map(|notes| &mut notes.list);
        lists.for_each(|list| list.retain(|note| note.database != database || *note.key != *key));
    });
    tell(told, database, key);
}

fn is_one_of(word: &[u8], known: &[&[u8]]) -> bool {
    known.iter().any(|known| word.eq_ignore_ascii_case(known))
}

fn find_event(name: &[u8]) -> Option<Told> {
    let found = EVENTS.iter().find(|(names, ..)| names.contains(&name));
    found.map(|(_, letter, event)| (*letter, *event))
}

fn read_count(word: Option<&Key>) -> usize {
    word.and_then(|word| parse_number(word, 0..=i64::from(i32::MAX)))
        .unwrap_or_default() as usize
}

fn find_options<'a>(name: &[u8], request: &'a [Key]) -> &'a [Key] {
    let start = match name {
        b"SET" => 3,
        b"MSETEX" => 2 + 2 * read_count(request.get(1)),
        _ => 2,
    };
    let rest = request.get(start..).unwrap_or_default();
    let ends = |word: &Key| match name {
        b"ZADD" => !is_one_of(word, &[b"NX", b"XX", b"GT", b"LT", b"CH", b"INCR"]),
        _ => word.eq_ignore_ascii_case(b"FIELDS"),
    };
    let end = rest.iter().position(ends).unwrap_or(rest.len());
    &rest[..end]
}

fn has_end(key: &[u8], held: &mut Locks) -> bool {
    let table = lock_shard(hash_key(key), held);
    table.is_some_and(|table| {
        table
            .look_at(key)
            .is_some_and(|item| item.expiry() != NEVER)
    })
}

fn plan_each(name: &[u8], request: &[Key], held: &mut Locks) -> Plan {
    let subcommand = request.get(1).filter(|_| name == b"XGROUP");
    let subcommand = subcommand.map(|word| word.to_ascii_uppercase());
    let Some((letter, mut event)) = find_event(subcommand.as_deref().unwrap_or(name)) else {
        return Plan::Each(None, None);
    };
    let has = |words: &[&[u8]]| {
        let mut options = find_options(name, request).iter();
        options.any(|option| is_one_of(option, words))
    };
    let mut then = None;
    match name {
        b"SETEX" | b"PSETEX" => then = Some((b'g', "expire")),
        b"INCREX" => {
            event = [event, "incrbyfloat"][usize::from(has(&[b"BYFLOAT"]))];
            let persists = has(&[b"PERSIST"]) && has_end(&request[1], held);
            let expire = has(&EXPIRY_WORDS).then_some((b'g', "expire"));
            then = expire.or(persists.then_some((b'g', "persist")));
        }
        b"SET" | b"MSETEX" | b"HSETEX" => {
            let expire = [(b'g', "expire"), (b'h', "hexpire")][usize::from(letter == b'h')];
            then = has(&EXPIRY_WORDS).then_some(expire);
        }
        b"GETEX" => event = [event, "persist"][usize::from(has(&[b"PERSIST"]))],
        b"HGETEX" => event = [event, "hpersist"][usize::from(has(&[b"PERSIST"]))],
        b"ZADD" => event = [event, "zincr"][usize::from(has(&[b"INCR"]))],
        b"LMPOP" | b"BLMPOP" | b"ZMPOP" | b"BZMPOP" => {
            let count = 1 + usize::from(name[0] == b'B');
            let side = request.get(count + 1 + read_count(request.get(count)));
            let is_last = side.is_some_and(|side| is_one_of(side, &[b"RIGHT", b"MAX"]));
            let last = ["rpop", "zpopmax"][usize::from(letter == b'z')];
            event = [event, last][usize::from(is_last)];
        }
        _ => {}
    }
    Plan::Each(Some((letter, event)), then)
}

fn plan(name: &[u8], request: &[Key], held: &mut Locks) -> Plan {
    match (name, request) {
        (b"RENAME" | b"RENAMENX", [_, from, _]) => {
            Plan::Put(Some((from.clone(), "rename_from")), "rename_to")
        }
        (b"MOVE", [_, key, ..]) => Plan::Put(Some((key.clone(), "move_from")), "move_to"),
        (b"COPY", _) => Plan::Put(None, "copy_to"),
        (b"SMOVE", [_, from, to, _]) => {
            Plan::Two([(from.clone(), (b's', "srem")), (to.clone(), (b's', "sadd"))])
        }
        (b"LMOVE" | b"BLMOVE" | b"RPOPLPUSH" | b"BRPOPLPUSH", [_, from, to, rest @ ..]) => {
            let is_named = name.ends_with(b"LMOVE");
            let ends = rest.iter().take(2 * usize::from(is_named));
            let mut ends = ends.map(|end| end.eq_ignore_ascii_case(b"RIGHT"));
            let pop = ["lpop", "rpop"][usize::from(ends.next().unwrap_or(true))];
            let push = ["lpush", "rpush"][usize::from(ends.next().unwrap_or(false))];
            Plan::Two([(to.clone(), (b'l', push)), (from.clone(), (b'l', pop))])
        }
        _ => plan_each(name, request, held),
    }
}

fn find_absent(name: &[u8], request: &[Key], held: &mut Locks) -> Vec<Key> {
    let is_told =
        CHOSEN.load(Relaxed) & mark(b'm') != 0 && name != b"SETRANGE" && !commands::is_script(name);
    let keys = commands::find_valid_keys(name, request).filter(|_| is_told);
    let keys = keys.into_iter().flatten().filter(|key| {
        let table = lock_shard(hash_key(key), held);
        table.is_some_and(|table| table.look_at(key).is_none())
    });
    keys.cloned().collect()
}

impl Watch {
    pub fn start(name: &[u8], request: &[Key], held: &mut Locks) -> Option<Watch> {
        if !is_on() {
            return None;
        }
        Some(Watch {
            absent: find_absent(name, request, held),
            reads_first: READ_FIRST.contains(&name),
            plan: plan(name, request, held),
            only_deletes: OF_STORED.contains(&name),
            database: held.database,
            misses: counts::own_misses(),
            outer: NOTES.replace(Some(Notes::default())),
        })
    }

    pub fn end(mut self) {
        let notes = NOTES.replace(self.outer.take()).unwrap_or_default().list;
        let misses = counts::own_misses().wrapping_sub(self.misses) as usize;
        // Of a command that reads and stores, only the keys it reads were missed.
        let others = self.absent.len().saturating_sub(misses);
        let others = others * usize::from(!self.reads_first);
        for key in self.absent.iter().skip(others).take(misses) {
            tell((b'm', "keymiss"), self.database, key);
        }
        match &self.plan {
            Plan::Each(told, then) => {
                for note in notes {
                    self.tell_note(&note, *told, *then);
                }
            }
            Plan::Two(pairs) => {
                for (key, told) in pairs {
                    for note in notes.iter().filter(|note| note.key == *key) {
                        self.tell_note(note, Some(*told), None);
                    }
                }
            }
            Plan::Put(from, to) => {
                for note in notes.iter().filter(|note| !note.is_removed) {
                    tell((b'n', "new"), note.database, &note.key);
                    if let Some((key, event)) = from {
                        tell((b'g', event), self.database, key);
                    }
                    tell((b'g', to), note.database, &note.key);
                }
            }
        }
    }

    fn tell_note(&self, note: &Note, told: Option<Told>, then: Option<Told>) {
        let (database, key) = (note.database, &note.key);
        let is_restored = told == Some(RESTORED) && !note.is_removed;
        if note.is_new || is_restored {
            tell((b'n', "new"), database, key);
        }
        if note.had_ended_fields {
            tell(ENDED_FIELDS, database, key);
        }
        let letter = told.map_or(b't', |(letter, _)| letter);
        let added = note.added.map(|event| (letter, event));
        // Fields that end at once are told in place of their new expiry, but after a new value.
        let replaces = letter == b'h' && told != Some((b'h', "hset"));
        let told = added.filter(|_| replaces).or(told);
        let added = added.filter(|_| letter == b't' || letter == b'h' && !replaces);
        let is_told = !(note.is_removed && self.only_deletes);
        let events = told.filter(|_| is_told).into_iter().chain(then);
        let deleted = note.is_removed.then_some(DELETED);
        for told in events.chain(added).chain(deleted) {
            tell(told, database, key);
        }
    }
}
