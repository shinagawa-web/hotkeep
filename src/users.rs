use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex};

use crate::measures::hold;
use crate::sha256::sha256;
use crate::{
    Key, NO_PASSWORD, Outcome, SYNTAX_ERROR, WRONG_LOGIN, descriptions, is_same, shorten,
    split_words,
};

pub const READ: u8 = 1;
pub const WRITE: u8 = 2;
const BOTH: u8 = READ | WRITE;
const HASH_LENGTH: usize = 64;
const DEFAULT: &[u8] = b"default";
const WRONG_RULE: &str = "Syntax error";
const UNKNOWN: &str = "Unknown command or category name in ACL";
const NO_WORD: &str = "Allowing first-arg of a subcommand is not supported";
const NO_KEYS_LEFT: &str = "Adding a pattern after the * pattern (or the 'allkeys' flag) is not \
    valid and does not have any effect. Try 'resetkeys' to start with an empty list of patterns";
const NO_CHANNELS_LEFT: &str = "Adding a pattern after the * pattern (or the 'allchannels' flag) \
    is not valid and does not have any effect. Try 'resetchannels' to start with an empty list of \
    channels";
const ABSENT: &str = "The password you are trying to remove from the user does not exist";
const WRONG_HASH: &str = "The password hash must be exactly 64 characters and contain only \
    lowercase hexadecimal characters";
pub const CATEGORIES: [&str; 22] = [
    "keyspace",
    "read",
    "write",
    "set",
    "sortedset",
    "list",
    "hash",
    "string",
    "bitmap",
    "hyperloglog",
    "geo",
    "stream",
    "pubsub",
    "admin",
    "fast",
    "slow",
    "blocking",
    "dangerous",
    "connection",
    "transaction",
    "scripting",
    "pathhash",
];

type Done = Result<(), &'static str>;

static USERS: LazyLock<Mutex<BTreeMap<Key, Arc<User>>>> = LazyLock::new(|| {
    let mut user = User::new(DEFAULT);
    for rule in ["on", "nopass", "allkeys", "allchannels", "allcommands"] {
        let _ = user.change(rule.as_bytes());
    }
    Mutex::new([(DEFAULT.into(), Arc::new(user))].into())
});
static VERSION: AtomicU64 = AtomicU64::new(0);

/// Rights to commands, keys and channels. A command needs all of its rights from one selector.
#[derive(Clone, Default)]
pub struct Selector {
    pub takes_all_keys: bool,
    pub keys: Vec<(Key, u8)>,
    pub takes_all_channels: bool,
    pub channels: Vec<Key>,
    starts_with_all: bool,
    commands: HashSet<&'static str>,
    words: HashMap<&'static str, Vec<Vec<u8>>>,
    rules: Vec<(bool, String)>,
}

#[derive(Clone)]
pub struct User {
    pub name: Key,
    is_on: bool,
    is_open: bool,
    pub passwords: Vec<String>,
    pub selectors: Vec<Selector>,
}

pub fn has_category(categories: &str, wanted: &str) -> bool {
    categories.split(' ').any(|category| category == wanted)
}

fn is_free(pattern: &[u8]) -> bool {
    let mut bytes = pattern.iter();
    !bytes.any(|byte| byte.is_ascii_whitespace() || matches!(byte, 0 | 0x0b))
}

fn read_rights(letters: &[u8]) -> Option<u8> {
    match &*letters.to_ascii_uppercase() {
        b"R" => Some(READ),
        b"W" => Some(WRITE),
        b"RW" | b"WR" => Some(BOTH),
        _ => None,
    }
}

fn read_hash(hash: &[u8]) -> Outcome<String> {
    let is_digit = |byte: &u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
    let is_hash = hash.len() == HASH_LENGTH && hash.iter().all(is_digit);
    let hash = String::from_utf8_lossy(hash);
    is_hash.then(|| hash.into()).ok_or(WRONG_HASH)
}

impl Selector {
    fn change(&mut self, rule: &[u8]) -> Done {
        match &*rule.to_ascii_lowercase() {
            b"allkeys" | b"~*" => self.take_keys(true),
            b"resetkeys" => self.take_keys(false),
            b"allchannels" | b"&*" => self.take_channels(true),
            b"resetchannels" => self.take_channels(false),
            b"allcommands" | b"+@all" => self.take_commands(true),
            b"nocommands" | b"-@all" => self.take_commands(false),
            [b'~' | b'%', ..] => self.add_keys(rule)?,
            [b'&', ..] => self.add_channels(&rule[1..])?,
            [sign @ (b'+' | b'-'), name @ ..] => {
                let name = str::from_utf8(name).map_err(|_| UNKNOWN)?;
                self.change_commands(*sign == b'+', name)?;
            }
            _ => return Err(WRONG_RULE),
        }
        Ok(())
    }

    fn take_keys(&mut self, takes_all: bool) {
        self.takes_all_keys = takes_all;
        self.keys.clear();
    }

    fn take_channels(&mut self, takes_all: bool) {
        self.takes_all_channels = takes_all;
        self.channels.clear();
    }

    fn take_commands(&mut self, takes_all: bool) {
        let names = descriptions::list_names().map(|(name, _)| name);
        self.commands = names.filter(|_| takes_all).collect();
        self.starts_with_all = takes_all;
        self.words.clear();
        self.rules.clear();
    }

    fn add_keys(&mut self, rule: &[u8]) -> Done {
        (!self.takes_all_keys).then_some(()).ok_or(NO_KEYS_LEFT)?;
        let start = rule.iter().position(|byte| *byte == b'~');
        let start = start.ok_or(WRONG_RULE)?;
        let rights = match start {
            0 => Some(BOTH),
            _ => read_rights(&rule[1..start]),
        };
        let pattern = &rule[start + 1..];
        let rights = rights.filter(|_| is_free(pattern)).ok_or(WRONG_RULE)?;
        let mut known = self.keys.iter_mut();
        match known.find(|(known, _)| **known == *pattern) {
            Some((_, known)) => *known |= rights,
            None => self.keys.push((pattern.into(), rights)),
        }
        Ok(())
    }

    fn add_channels(&mut self, pattern: &[u8]) -> Done {
        let has_room = !self.takes_all_channels;
        has_room.then_some(()).ok_or(NO_CHANNELS_LEFT)?;
        is_free(pattern).then_some(()).ok_or(WRONG_RULE)?;
        if !self.channels.iter().any(|known| **known == *pattern) {
            self.channels.push(pattern.into());
        }
        Ok(())
    }

    fn allow(&mut self, name: &'static str, allows: bool) {
        let names = descriptions::subcommand_names(name);
        for name in names.into_iter().chain([name]) {
            self.words.remove(name);
            if allows {
                self.commands.insert(name);
            } else {
                self.commands.remove(name);
            }
        }
    }

    fn change_commands(&mut self, allows: bool, name: &str) -> Done {
        if let Some(category) = name.strip_prefix('@') {
            let is_known = CATEGORIES.contains(&category);
            is_known.then_some(()).ok_or(UNKNOWN)?;
            for (name, [_, categories, _]) in descriptions::list_names() {
                if has_category(categories, category) {
                    self.allow(name, allows);
                }
            }
        } else if let Some(found) = descriptions::find_name(name) {
            self.allow(found, allows);
        } else {
            let (command, word) = name.rsplit_once('|').filter(|_| allows).ok_or(UNKNOWN)?;
            let command = descriptions::find_name(command).ok_or(UNKNOWN)?;
            (!command.contains('|')).then_some(()).ok_or(NO_WORD)?;
            (!word.is_empty()).then_some(()).ok_or(WRONG_RULE)?;
            let has_subcommands = !descriptions::subcommand_names(command).is_empty();
            (!has_subcommands).then_some(()).ok_or(UNKNOWN)?;
            let words = self.words.entry(command).or_default();
            words.push(word.into());
        }
        self.rules.retain(|(_, rule)| {
            let rest = rule.strip_prefix(name);
            !rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('|'))
        });
        self.rules.push((allows, name.into()));
        Ok(())
    }

    pub fn allows(&self, name: &str, word: Option<&Key>) -> bool {
        let mut words = self.words.get(name).into_iter().flatten();
        let is_named = |word: &Key| words.any(|known| word.eq_ignore_ascii_case(known));
        self.commands.contains(name) || word.is_some_and(is_named)
    }

    pub fn is_unlimited(&self) -> bool {
        let takes_all = self.takes_all_keys && self.takes_all_channels;
        takes_all && self.starts_with_all && self.rules.is_empty()
    }

    pub fn show_commands(&self) -> String {
        let mut text = String::from(["-@all", "+@all"][usize::from(self.starts_with_all)]);
        for (allows, rule) in &self.rules {
            text.push_str([" -", " +"][usize::from(*allows)]);
            text.push_str(rule);
        }
        text
    }

    pub fn show_keys(&self) -> Vec<u8> {
        let all = self.takes_all_keys.then_some(b"~*".to_vec());
        let shown = self.keys.iter().map(|(pattern, rights)| {
            let start: &[u8] = match *rights {
                READ => b"%R~",
                WRITE => b"%W~",
                _ => b"~",
            };
            [start, pattern].concat()
        });
        all.into_iter().chain(shown).collect::<Vec<_>>().join(&b' ')
    }

    pub fn show_channels(&self) -> Vec<u8> {
        let all = self.takes_all_channels.then_some(b"&*".to_vec());
        let shown = self.channels.iter();
        let shown = shown.map(|pattern| [b"&", &**pattern].concat());
        all.into_iter().chain(shown).collect::<Vec<_>>().join(&b' ')
    }

    fn describe(&self) -> Vec<u8> {
        let no_channels = (!self.takes_all_channels).then_some(b"resetchannels".to_vec());
        let parts = [
            self.show_keys(),
            no_channels.unwrap_or_default(),
            self.show_channels(),
            self.show_commands().into(),
        ];
        let parts = parts.into_iter().filter(|part| !part.is_empty());
        parts.collect::<Vec<_>>().join(&b' ')
    }
}

impl User {
    fn new(name: &[u8]) -> User {
        User {
            name: name.into(),
            is_on: false,
            is_open: false,
            passwords: Vec::new(),
            selectors: vec![Selector::default()],
        }
    }

    fn change(&mut self, rule: &[u8]) -> Done {
        match (&*rule.to_ascii_lowercase(), rule) {
            (b"", _) => {}
            (b"on", _) => self.is_on = true,
            (b"off", _) => self.is_on = false,
            (b"nopass", _) => self.reset_passwords(true),
            (b"resetpass", _) => self.reset_passwords(false),
            (b"clearselectors", _) => self.selectors.truncate(1),
            (b"reset", _) => *self = User::new(&self.name),
            (_, [b'>', password @ ..]) => self.add_password(sha256(password)),
            (_, [b'#', hash @ ..]) => self.add_password(read_hash(hash)?),
            (_, [b'<', password @ ..]) => self.remove_password(&sha256(password))?,
            (_, [b'!', hash @ ..]) => self.remove_password(&read_hash(hash)?)?,
            (_, [b'(', rules @ .., b')']) => {
                let mut selector = Selector::default();
                let rules = split_words(rules).unwrap_or_default();
                let mut rules = rules.iter();
                rules.try_for_each(|rule| selector.change(rule))?;
                self.selectors.push(selector);
            }
            _ => self.selectors[0].change(rule)?,
        }
        Ok(())
    }

    fn reset_passwords(&mut self, is_open: bool) {
        self.is_open = is_open;
        self.passwords.clear();
    }

    fn add_password(&mut self, hash: String) {
        self.is_open = false;
        if !self.passwords.contains(&hash) {
            self.passwords.push(hash);
        }
    }

    fn remove_password(&mut self, hash: &String) -> Done {
        let is_known = self.passwords.contains(hash);
        self.passwords.retain(|known| known != hash);
        is_known.then_some(()).ok_or(ABSENT)
    }

    fn takes(&self, password: &[u8]) -> bool {
        let hash = sha256(password);
        let mut known = self.passwords.iter();
        let is_known = known.any(|known| is_same(known.as_bytes(), hash.as_bytes()));
        self.is_on && (self.is_open || is_known)
    }

    pub fn is_unlimited(&self) -> bool {
        self.selectors.iter().any(Selector::is_unlimited)
    }

    pub fn list_flags(&self) -> Vec<&'static str> {
        let flags = [["off", "on"][usize::from(self.is_on)], "nopass"];
        flags[..1 + usize::from(self.is_open)].into()
    }

    pub fn describe(&self) -> Vec<u8> {
        let flags = self.list_flags().into_iter().map(|flag| flag.into());
        let hashes = self.passwords.iter().map(|hash| format!("#{hash}").into());
        let rules = self.selectors[0].describe();
        let others = self.selectors[1..].iter();
        let others = others.map(|other| [b"(", &*other.describe(), b")"].concat());
        let parts = flags.chain(hashes).chain([rules]).chain(others);
        parts.collect::<Vec<Vec<u8>>>().join(&b' ')
    }
}

/// A selector may come in several words, which are joined here.
fn join_selectors(words: &[Key]) -> Result<Vec<Vec<u8>>, Vec<u8>> {
    let mut rules = Vec::new();
    let mut rest = words.iter();
    while let Some(word) = rest.next() {
        let mut rule = word.to_vec();
        while rule.starts_with(b"(") && !rule.ends_with(b")") {
            let Some(next) = rest.next() else {
                let start = b"-ERR Unmatched parenthesis in acl selector starting at '";
                return Err([start, &*shorten(word, word.len()), b"'.\r\n"].concat());
            };
            rule.push(b' ');
            rule.extend(&**next);
        }
        rules.push(rule);
    }
    Ok(rules)
}

/// Returns the user from before, if there was one, and the changed one.
pub fn change(name: &[u8], words: &[Key]) -> Result<(Option<Arc<User>>, Arc<User>), Vec<u8>> {
    if !is_free(name) {
        return Err("-ERR Usernames can't contain spaces or null characters\r\n".into());
    }
    let rules = join_selectors(words)?;
    let mut users = hold(&USERS);
    let before = users.get(name).cloned();
    let mut user = before.as_deref().cloned();
    let mut user = user.take().unwrap_or_else(|| User::new(name));
    for rule in rules {
        user.change(&rule).map_err(|error| {
            let shown = shorten(&rule, rule.len());
            let start = b"-ERR Error in ACL SETUSER modifier '";
            [start, &*shown, b"': ", error.as_bytes(), b"\r\n"].concat()
        })?;
    }
    let user = Arc::new(user);
    users.insert(name.into(), user.clone());
    VERSION.fetch_add(1, Relaxed);
    Ok((before, user))
}

pub fn remove(name: &[u8]) -> bool {
    hold(&USERS).remove(name).is_some()
}

pub fn set_password(password: &[u8]) {
    let mut users = hold(&USERS);
    if let Some(user) = users.get_mut(DEFAULT) {
        let user = Arc::make_mut(user);
        user.reset_passwords(password.is_empty());
        if !password.is_empty() {
            user.add_password(sha256(password));
        }
    }
    VERSION.fetch_add(1, Relaxed);
}

pub fn version() -> u64 {
    VERSION.load(Relaxed)
}

pub fn find(name: &[u8]) -> Option<Arc<User>> {
    hold(&USERS).get(name).cloned()
}

pub fn find_default() -> Arc<User> {
    hold(&USERS)[DEFAULT].clone()
}

pub fn list() -> Vec<Arc<User>> {
    hold(&USERS).values().cloned().collect()
}

pub fn needs_login() -> bool {
    let user = find_default();
    !user.is_on || !user.is_open
}

pub fn log_in(login: &[Key]) -> Outcome<Arc<User>> {
    let (name, password) = match login {
        [] => return Err("-ERR wrong number of arguments for 'auth' command\r\n"),
        [_] if find_default().is_open => return Err(NO_PASSWORD),
        [password] => (DEFAULT, password),
        [name, password] => (&**name, password),
        _ => return Err(SYNTAX_ERROR),
    };
    let user = find(name).filter(|user| user.takes(password));
    user.ok_or(WRONG_LOGIN)
}
