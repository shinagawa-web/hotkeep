use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound::{Excluded, Unbounded};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use crate::channels::{self, FORWARDED, LOST, TOLD};
use crate::clients::{self, BROADCASTING, BROKEN, Client, Listed, NO_REDIRECTION, TRACKING};
use crate::measures::{SETTINGS, TRACKED_KEYS, hold};
use crate::{
    Key, NOT_A_NUMBER, SHARDS, SYNTAX_ERROR, bulk, bulks, commands, copies, parse_number, set_kind,
    write_integer,
};

const SWEPT_TOGETHER: usize = 1000;
const FORGOTTEN_TOGETHER: usize = 100;
const EVERY_KEY: &[u8] = b"";
const NO_CLIENT: &str = "-ERR The client ID you want redirect to does not exist\r\n";
const TWO_CLIENTS: &str = "-ERR A client can only redirect to a single other client\r\n";
const NEEDS_BROADCAST: &str = "-ERR PREFIX option requires BCAST mode to be enabled\r\n";
const OTHER_MODE: &str = "-ERR You can't switch BCAST mode on/off before disabling tracking for \
    this client, and then re-enabling it with a different mode.\r\n";
const NO_CHOICE: &str = "-ERR OPTIN and OPTOUT are not compatible with BCAST\r\n";
const BOTH_CHOICES: &str = "-ERR You can't specify both OPTIN mode and OPTOUT mode\r\n";
const OTHER_CHOICE: &str = "-ERR You can't switch OPTIN/OPTOUT mode before disabling tracking for \
    this client, and then re-enabling it with a different mode.\r\n";
const NOT_CHOOSING: &str = "-ERR CLIENT CACHING can be called only when the client is in tracking \
    mode with OPTIN or OPTOUT mode enabled\r\n";
const NOT_IN: &str =
    "-ERR CLIENT CACHING YES is only valid when tracking is enabled in OPTIN mode.\r\n";
const NOT_OUT: &str =
    "-ERR CLIENT CACHING NO is only valid when tracking is enabled in OPTOUT mode.\r\n";

static COUNT: AtomicUsize = AtomicUsize::new(0);
static LONGEST: AtomicUsize = AtomicUsize::new(0);
static HAS_LEFT: AtomicBool = AtomicBool::new(false);
static TRACKERS: Mutex<BTreeMap<u64, Arc<Tracker>>> = Mutex::new(BTreeMap::new());
static READ: Mutex<Read> = Mutex::new(Read {
    keys: BTreeMap::new(),
    pairs: 0,
    last: None,
});
static PREFIXES: Mutex<BTreeMap<Key, BTreeSet<u64>>> = Mutex::new(BTreeMap::new());

thread_local! {
    // The client that this thread serves now, or no number for what ends by itself meanwhile.
    static SERVED: Cell<Option<Option<u64>>> = const { Cell::new(None) };
    // The changed keys by prefix, each with the client that changed it last.
    static CHANGED: RefCell<Changed> = const { RefCell::new(BTreeMap::new()) };
}

type Changed = BTreeMap<Key, BTreeMap<Key, Option<u64>>>;

/// The keys that clients have read, with the clients, which may be gone.
struct Read {
    keys: BTreeMap<Key, Vec<u64>>,
    pairs: usize,
    last: Option<Key>,
}

#[derive(Clone, Default)]
struct Options {
    redirect: u64,
    is_broadcast: bool,
    opts_in: bool,
    opts_out: bool,
    skips_own: bool,
    prefixes: Vec<Key>,
}

pub struct Tracker {
    client: Arc<Listed>,
    options: Options,
}

impl Read {
    fn add(&mut self, key: &Key, id: u64) {
        let clients = match self.keys.get_mut(&**key) {
            Some(clients) => clients,
            None => self.keys.entry(key.clone()).or_default(),
        };
        if let Err(place) = clients.binary_search(&id) {
            clients.insert(place, id);
            self.pairs += 1;
        }
    }

    fn take(&mut self, key: &[u8]) -> Vec<u64> {
        let clients = self.keys.remove(key).unwrap_or_default();
        self.pairs -= clients.len();
        clients
    }

    fn next_key(&mut self) -> Option<Key> {
        let last = self.last.take();
        let after = last.as_ref().map_or(Unbounded, Excluded);
        let mut rest = self.keys.range::<Key, _>((after, Unbounded));
        let next = rest.next().or_else(|| self.keys.first_key_value());
        self.last = next.map(|(key, _)| key.clone());
        self.last.clone()
    }
}

impl Tracker {
    fn tell(&self, text: &[u8]) {
        let redirect = self.options.redirect;
        if redirect == 0 {
            channels::send_to(&self.client, TOLD, text);
        } else if let Some(client) = clients::find(redirect) {
            channels::send_to(&client, FORWARDED, text);
        } else {
            self.client.set(BROKEN, true);
            channels::send_to(&self.client, LOST, redirect.to_string().as_bytes());
        }
    }

    fn tell_keys<'a>(&self, keys: impl ExactSizeIterator<Item = &'a Key>) {
        let mut text = Vec::new();
        if bulks('*', keys.len(), keys, &mut text).is_some() {
            self.tell(&text);
        }
    }

    fn show(&self, is_chosen: bool) -> Vec<&'static str> {
        let options = &self.options;
        let flags = [
            (true, "on"),
            (options.is_broadcast, "bcast"),
            (options.opts_in, "optin"),
            (options.opts_in && is_chosen, "caching-yes"),
            (options.opts_out, "optout"),
            (options.opts_out && is_chosen, "caching-no"),
            (options.skips_own, "noloop"),
            (self.client.has(BROKEN), "broken_redirect"),
        ];
        let shown = flags.iter().filter(|(is_on, _)| *is_on);
        shown.map(|(_, flag)| *flag).collect()
    }
}

#[inline(always)]
pub fn is_on() -> bool {
    COUNT.load(Relaxed) != 0
}

/// Runs a part of serving a client, whose changes are told at the end of it.
pub fn serve<T>(id: u64, run: impl FnOnce() -> T) -> T {
    SERVED.set(Some(Some(id)));
    let done = run();
    SERVED.set(None);
    if is_on() {
        tell_changed();
    }
    done
}

/// Runs a change that no client asked for.
pub fn without_client<T>(run: impl FnOnce() -> T) -> T {
    let served = SERVED.get();
    SERVED.set(served.map(|_| None));
    let done = run();
    SERVED.set(served);
    done
}

fn find_tracker(id: u64) -> Option<Arc<Tracker>> {
    hold(&TRACKERS).get(&id).cloned()
}

#[inline(always)]
pub fn note_change(table: usize, key: &[u8]) {
    if is_on() && !copies::is_beside(table / SHARDS) {
        tell_change(key);
    }
}

#[cold]
fn tell_change(key: &[u8]) {
    let served = SERVED.get();
    let own = served.flatten();
    let readers = hold(&READ).take(key);
    tell_readers(&readers, key, own);
    note_prefixes(key, own);
    if served.is_none() {
        tell_changed();
    }
}

fn tell_readers(readers: &[u64], key: &[u8], own: Option<u64>) {
    let key = Key::from(key);
    for (tracker, id) in readers
        .iter()
        .filter_map(|id| find_tracker(*id).zip(Some(*id)))
    {
        let is_skipped = tracker.options.skips_own && own == Some(id);
        if !tracker.options.is_broadcast && !is_skipped {
            tracker.tell_keys([&key].into_iter());
        }
    }
}

fn note_prefixes(key: &[u8], own: Option<u64>) {
    let prefixes = hold(&PREFIXES);
    if prefixes.is_empty() {
        return;
    }
    let longest = LONGEST.load(Relaxed).min(key.len());
    CHANGED.with_borrow_mut(|changed| {
        for length in 0..=longest {
            if let Some((prefix, _)) = prefixes.get_key_value(&key[..length]) {
                let keys = changed.entry(prefix.clone()).or_default();
                keys.insert(key.into(), own);
            }
        }
    });
}

fn tell_changed() {
    for (prefix, keys) in CHANGED.take() {
        let clients = hold(&PREFIXES).get(&prefix).cloned().unwrap_or_default();
        let found = clients.into_iter();
        let found = found.filter_map(|id| Some((id, find_tracker(id)?)));
        for (id, tracker) in found {
            let skips_own = tracker.options.skips_own;
            let told = keys.iter().filter(|(_, by)| !skips_own || **by != Some(id));
            let told: Vec<_> = told.map(|(key, _)| key).collect();
            if !told.is_empty() {
                tracker.tell_keys(told.into_iter());
            }
        }
    }
}

pub fn note_all_changed() {
    // Keys may be left from clients that no longer track.
    let mut read = hold(&READ);
    read.keys.clear();
    read.pairs = 0;
    drop(read);
    let trackers: Vec<_> = hold(&TRACKERS).values().cloned().collect();
    trackers.iter().for_each(|tracker| tracker.tell(EVERY_KEY));
}

/// Notes the keys before they are read, so that no change after it is missed.
pub fn note_read(name: &[u8], request: &[Key], client: &Client) {
    let Some(tracker) = &client.tracker else {
        return;
    };
    let options = &tracker.options;
    let is_left_out = options.opts_in && !client.is_chosen || options.opts_out && client.is_chosen;
    if options.is_broadcast
        || is_left_out
        || commands::is_script(name)
        || commands::is_for_channels(name)
        || commands::is_valid_write(name, request)
    {
        return;
    }
    let Some(keys) = commands::find_valid_keys(name, request) else {
        return;
    };
    let mut read = hold(&READ);
    keys.for_each(|key| read.add(key, client.id));
    drop(read);
    forget_some();
}

/// Tells keys until no more than the limit are left.
pub fn forget_some() {
    let most = SETTINGS[TRACKED_KEYS].get() as usize;
    loop {
        let mut read = hold(&READ);
        let count = read.keys.len();
        let excess = if most == 0 {
            0
        } else {
            count.saturating_sub(most)
        };
        let mut taken = Vec::new();
        for _ in 0..excess.min(FORGOTTEN_TOGETHER) {
            let key = read.next_key();
            taken.extend(key.map(|key| (read.take(&key), key)));
        }
        drop(read);
        if taken.is_empty() {
            return;
        }
        for (readers, key) in taken {
            tell_readers(&readers, &key, None);
        }
    }
}

/// Forgets clients that are gone.
pub fn sweep() {
    if HAS_LEFT.swap(false, Relaxed) {
        sweep_all();
    }
}

pub fn sweep_all() {
    let mut last = None::<Key>;
    loop {
        let mut read = hold(&READ);
        let known = clients::list_ids();
        let after = last.as_ref().map_or(Unbounded, Excluded);
        let (mut removed, mut empty, mut count) = (0, Vec::new(), 0);
        let mut next = None;
        for (key, clients) in read
            .keys
            .range_mut::<Key, _>((after, Unbounded))
            .take(SWEPT_TOGETHER)
        {
            let before = clients.len();
            clients.retain(|id| known.contains(id));
            removed += before - clients.len();
            if clients.is_empty() {
                empty.push(key.clone());
            }
            count += 1;
            next = Some(key.clone());
        }
        read.pairs -= removed;
        for key in empty {
            read.keys.remove(&key);
        }
        if count < SWEPT_TOGETHER {
            return;
        }
        last = next;
    }
}

pub fn count() -> [usize; 4] {
    let read = hold(&READ);
    let [keys, pairs] = [read.keys.len(), read.pairs];
    drop(read);
    [COUNT.load(Relaxed), keys, pairs, hold(&PREFIXES).len()]
}

fn read_options(words: &[Key]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut rest = words.iter();
    while let Some(word) = rest.next() {
        match &*word.to_ascii_uppercase() {
            b"BCAST" => options.is_broadcast = true,
            b"OPTIN" => options.opts_in = true,
            b"OPTOUT" => options.opts_out = true,
            b"NOLOOP" => options.skips_own = true,
            b"PREFIX" => {
                let prefix = rest.next().ok_or(SYNTAX_ERROR)?;
                options.prefixes.push(prefix.clone());
            }
            b"REDIRECT" => {
                let id = rest.next().ok_or(SYNTAX_ERROR)?;
                (options.redirect == 0).then_some(()).ok_or(TWO_CLIENTS)?;
                let id = parse_number(id, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
                clients::find(id as u64).ok_or(NO_CLIENT)?;
                options.redirect = id as u64;
            }
            _ => return Err(SYNTAX_ERROR.into()),
        }
    }
    Ok(options)
}

fn check_options(options: &Options, before: Option<&Options>) -> Result<(), String> {
    let chooses = options.opts_in || options.opts_out;
    let has_other_mode = before.is_some_and(|before| before.is_broadcast != options.is_broadcast);
    let has_other_choice = before.is_some_and(|before| {
        options.opts_in && before.opts_out || options.opts_out && before.opts_in
    });
    let errors = [
        (
            !options.is_broadcast && !options.prefixes.is_empty(),
            NEEDS_BROADCAST,
        ),
        (has_other_mode, OTHER_MODE),
        (options.is_broadcast && chooses, NO_CHOICE),
        (options.opts_in && options.opts_out, BOTH_CHOICES),
        (has_other_choice, OTHER_CHOICE),
    ];
    let error = errors.iter().find(|(is_wrong, _)| *is_wrong);
    error.map_or(Ok(()), |(_, error)| Err(error.to_string()))?;
    let before = before.map_or(&[][..], |before| &before.prefixes);
    check_prefixes(&options.prefixes, before)
}

fn check_prefixes(prefixes: &[Key], before: &[Key]) -> Result<(), String> {
    for (place, prefix) in prefixes.iter().enumerate() {
        let overlaps = |other: &&Key| other.starts_with(prefix) || prefix.starts_with(other);
        let existing = before.iter().find(overlaps);
        let existing = existing.map(|other| ("an existing", other));
        let provided = prefixes[place + 1..].iter().find(overlaps);
        let provided = provided.map(|other| ("another provided", other));
        if let Some((kind, other)) = existing.or(provided) {
            let [prefix, other] = [prefix, other].map(|text| String::from_utf8_lossy(text));
            return Err(format!(
                "-ERR Prefix '{prefix}' overlaps with {kind} prefix '{other}'. Prefixes for a \
                 single client must not overlap.\r\n"
            ));
        }
    }
    Ok(())
}

pub fn change(words: &[Key], client: &mut Client) -> Result<(), Vec<u8>> {
    let options = read_options(&words[1..])?;
    match &*words[0].to_ascii_uppercase() {
        b"ON" => start(options, client)?,
        b"OFF" => stop(client),
        _ => return Err(SYNTAX_ERROR.into()),
    }
    Ok(())
}

fn start(mut options: Options, client: &mut Client) -> Result<(), String> {
    let before = client.tracker.as_ref().map(|tracker| &tracker.options);
    check_options(&options, before)?;
    if options.is_broadcast {
        let has_none = options.prefixes.is_empty();
        let all = has_none.then(Key::default);
        options.prefixes.extend(all);
        let before = before.map_or(&[][..], |before| &before.prefixes);
        options.prefixes.extend(before.iter().cloned());
        options.prefixes.sort();
        options.prefixes.dedup();
    }
    let listed = &client.listed;
    listed.set(TRACKING, true);
    listed.set(BROKEN, false);
    listed.set(BROADCASTING, options.is_broadcast);
    listed.note_redirection(options.redirect as i64);
    channels::open(client);
    let mut prefixes = hold(&PREFIXES);
    for prefix in &options.prefixes {
        LONGEST.fetch_max(prefix.len(), Relaxed);
        prefixes
            .entry(prefix.clone())
            .or_default()
            .insert(client.id);
    }
    drop(prefixes);
    let tracker = Arc::new(Tracker {
        client: client.listed.clone(),
        options,
    });
    let mut trackers = hold(&TRACKERS);
    trackers.insert(client.id, tracker.clone());
    COUNT.store(trackers.len(), Relaxed);
    drop(trackers);
    client.tracker = Some(tracker);
    client.has_tracked = true;
    Ok(())
}

pub fn stop(client: &mut Client) {
    let Some(tracker) = client.tracker.take() else {
        return;
    };
    client.is_chosen = false;
    for flag in [TRACKING, BROKEN, BROADCASTING] {
        client.listed.set(flag, false);
    }
    client.listed.note_redirection(NO_REDIRECTION);
    let mut trackers = hold(&TRACKERS);
    trackers.remove(&client.id);
    COUNT.store(trackers.len(), Relaxed);
    drop(trackers);
    let mut prefixes = hold(&PREFIXES);
    for prefix in &tracker.options.prefixes {
        if let Some(clients) = prefixes.get_mut(prefix) {
            clients.remove(&client.id);
            if clients.is_empty() {
                prefixes.remove(prefix);
            }
        }
    }
    let longest = prefixes.keys().map(|prefix| prefix.len()).max();
    LONGEST.store(longest.unwrap_or_default(), Relaxed);
}

pub fn leave(client: &mut Client) {
    stop(client);
    if client.has_tracked {
        HAS_LEFT.store(true, Relaxed);
    }
}

/// Whether the keys of the next command are noted, or are left out.
pub fn choose(word: &[u8], client: &mut Client) -> Result<(), Vec<u8>> {
    let tracker = client.tracker.as_ref().ok_or(NOT_CHOOSING)?;
    let (can_choose, error) = match &*word.to_ascii_uppercase() {
        b"YES" => (tracker.options.opts_in, NOT_IN),
        b"NO" => (tracker.options.opts_out, NOT_OUT),
        _ => return Err(SYNTAX_ERROR.into()),
    };
    can_choose.then_some(()).ok_or(error)?;
    client.is_chosen = true;
    Ok(())
}

pub fn show_redirection(client: &Client, replies: &mut Vec<u8>) {
    write_integer(b':', client.listed.redirection(), replies);
}

pub fn describe(client: &Client, replies: &mut Vec<u8>) -> Option<()> {
    let tracker = client.tracker.as_ref();
    let flags = tracker.map_or(vec!["off"], |tracker| tracker.show(client.is_chosen));
    let prefixes = tracker.map_or(&[][..], |tracker| &tracker.options.prefixes);
    let start: &[u8] = if client.protocol == 3 {
        b"%3\r\n"
    } else {
        b"*6\r\n"
    };
    replies.extend(start);
    bulk(b"flags", replies)?;
    let kind = set_kind(client.protocol);
    bulks(kind, flags.len(), flags.iter(), replies)?;
    bulk(b"redirect", replies)?;
    show_redirection(client, replies);
    bulk(b"prefixes", replies)?;
    bulks('*', prefixes.len(), prefixes.iter(), replies)
}
