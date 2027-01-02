use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::iter::once;
use std::mem;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex};

use crate::measures::hold;
use crate::sha256::{add_up, sha256, show};
use crate::{
    Key, NO_PASSWORD, Outcome, SYNTAX_ERROR, WRONG_LOGIN, descriptions, is_same, parse_number,
    shorten, split_words,
};

pub const READ: u8 = 1;
pub const WRITE: u8 = 2;
const BOTH: u8 = READ | WRITE;
const HASH_LENGTH: usize = 64;
pub const DEFAULT: &[u8] = b"default";
const WRONG_RULE: &str = "Syntax error";
pub const UNKNOWN: &str = "Unknown command or category name in ACL";
const NO_WORD: &str = "Allowing first-arg of a subcommand is not supported";
const NO_KEYS_LEFT: &str = "Adding a pattern after the * pattern (or the 'allkeys' flag) is not \
    valid and does not have any effect. Try 'resetkeys' to start with an empty list of patterns";
const NO_CHANNELS_LEFT: &str = "Adding a pattern after the * pattern (or the 'allchannels' flag) \
    is not valid and does not have any effect. Try 'resetchannels' to start with an empty list of \
    channels";
const ABSENT: &str = "The password you are trying to remove from the user does not exist";
const WRONG_HASH: &str = "The password hash must be exactly 64 characters and contain only \
    lowercase hexadecimal characters";
const WRONG_DATABASE: &str = "The provided database ID is out of range";
const NO_ROLE: &str = "The specified ACL role does not exist";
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

/// Whether new users may use all channels.
pub static STARTS_WITH_CHANNELS: AtomicBool = AtomicBool::new(false);
static ROLES: Mutex<BTreeMap<Key, Arc<User>>> = Mutex::new(BTreeMap::new());
static USERS: LazyLock<Mutex<BTreeMap<Key, Arc<User>>>> = LazyLock::new(|| {
    let user = Arc::new(User::make_default());
    Mutex::new([(DEFAULT.into(), user)].into())
});
static VERSION: AtomicU64 = AtomicU64::new(0);

pub type Roles = BTreeMap<Key, Arc<User>>;

#[derive(Default)]
pub struct Known {
    pub users: BTreeMap<Key, Arc<User>>,
    pub roles: Roles,
}

/// Rights to commands, keys, channels and databases. A command needs all of its rights from one selector.
#[derive(Clone, Default)]
pub struct Selector {
    pub takes_all_keys: bool,
    pub keys: Vec<(Key, u8)>,
    pub takes_all_channels: bool,
    pub channels: Vec<Key>,
    /// None for all databases.
    databases: Option<BTreeSet<usize>>,
    starts_with_all: bool,
    commands: HashSet<&'static str>,
    words: HashMap<&'static str, Vec<Vec<u8>>>,
    rules: Vec<(bool, String)>,
}

/// A role is a user without passwords, who cannot log in.
#[derive(Clone)]
pub struct User {
    pub name: Key,
    is_on: bool,
    is_open: bool,
    pub passwords: Vec<String>,
    pub selectors: Vec<Selector>,
    pub roles: Vec<Key>,
    of_roles: Vec<Selector>,
}

pub fn has_category(categories: &str, wanted: &str) -> bool {
    categories.split(' ').any(|category| category == wanted)
}

pub fn is_free(pattern: &[u8]) -> bool {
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

fn read_databases(numbers: &[u8]) -> Outcome<BTreeSet<usize>> {
    let read = |number: &[u8]| {
        let number = parse_number(number, i64::MIN..=i64::MAX).ok_or(WRONG_RULE)?;
        let number = i32::try_from(number).ok();
        let number = number.and_then(|number| number.try_into().ok());
        number.ok_or(WRONG_DATABASE)
    };
    numbers.split(|byte| *byte == b',').map(read).collect()
}

pub fn check_role_name(name: &[u8]) -> Outcome<()> {
    let is_wrong = |byte: &u8| !byte.is_ascii_graphic();
    if name.is_empty() {
        Err("Role names can't be empty")
    } else if name.iter().any(is_wrong) {
        Err("Role names can only contain printable ASCII characters")
    } else if name.contains(&b',') {
        Err("Role names can't contain commas")
    } else if name.iter().any(|byte| b"\"'\\".contains(byte)) {
        Err("Role names can't contain quotes or backslashes")
    } else {
        Ok(())
    }
}

impl Selector {
    fn new() -> Selector {
        Selector {
            takes_all_channels: STARTS_WITH_CHANNELS.load(Relaxed),
            ..Selector::default()
        }
    }

    fn change(&mut self, rule: &[u8]) -> Done {
        match &*rule.to_ascii_lowercase() {
            b"allkeys" | b"~*" => self.take_keys(true),
            b"resetkeys" => self.take_keys(false),
            b"allchannels" | b"&*" => self.take_channels(true),
            b"resetchannels" => self.take_channels(false),
            b"alldbs" => self.databases = None,
            b"resetdbs" => self.databases = Some(BTreeSet::new()),
            [b'd', b'b', b'=', numbers @ ..] => self.databases = Some(read_databases(numbers)?),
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
        let mut parts = rule.splitn(2, |byte| *byte == b'~');
        let rights = match parts.next() {
            Some([b'%', rights @ ..]) => read_rights(rights),
            _ => Some(BOTH),
        };
        // Without a sign ~ the pattern is empty, as in Valkey.
        let pattern = parts.next().unwrap_or_default();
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
        takes_all && self.starts_with_all && self.rules.is_empty() && self.databases.is_none()
    }

    pub fn allows_database(&self, database: usize) -> bool {
        let databases = self.databases.as_ref();
        databases.is_none_or(|known| known.contains(&database))
    }

    pub fn show_databases(&self) -> String {
        let Some(databases) = &self.databases else {
            return "alldbs".into();
        };
        let numbers: Vec<_> = databases.iter().map(usize::to_string).collect();
        let start = ["db=", ""][usize::from(numbers.is_empty())];
        start.to_string() + &numbers.join(",")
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
        let databases = match &self.databases {
            None => String::new(),
            Some(known) if known.is_empty() => "resetdbs".into(),
            Some(_) => self.show_databases(),
        };
        let parts = [
            self.show_keys(),
            no_channels.unwrap_or_default(),
            self.show_channels(),
            databases.into(),
            self.show_commands().into(),
        ];
        let parts = parts.into_iter().filter(|part| !part.is_empty());
        parts.collect::<Vec<_>>().join(&b' ')
    }
}

impl User {
    fn make_default() -> User {
        let mut user = User::new(DEFAULT);
        for rule in ["on", "nopass", "allkeys", "allchannels", "allcommands"] {
            let _ = user.change(rule.as_bytes(), &BTreeMap::new());
        }
        user
    }

    pub fn new(name: &[u8]) -> User {
        User {
            name: name.into(),
            is_on: false,
            is_open: false,
            passwords: Vec::new(),
            selectors: vec![Selector::new()],
            roles: Vec::new(),
            of_roles: Vec::new(),
        }
    }

    pub fn change(&mut self, rule: &[u8], roles: &Roles) -> Done {
        match (&*rule.to_ascii_lowercase(), rule) {
            (b"" | b"sanitize-payload" | b"skip-sanitize-payload", _) => {}
            (b"resetroles", _) => self.take_roles(Vec::new(), roles),
            ([b'r', b'o', b'l', b'e', b'=', ..], [_, _, _, _, _, names @ ..]) => {
                let names = read_roles(names, roles)?;
                self.take_roles(names, roles);
            }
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
                let mut selector = Selector::new();
                let rules = split_words(rules).unwrap_or_default();
                let mut rules = rules.iter();
                rules.try_for_each(|rule| selector.change(rule))?;
                self.selectors.push(selector);
            }
            _ => self.selectors[0].change(rule)?,
        }
        Ok(())
    }

    fn change_role(&mut self, rule: &[u8], roles: &Roles) -> Done {
        let is_shared = rule.starts_with(b"(") || rule.eq_ignore_ascii_case(b"clearselectors");
        if is_shared || rule.is_empty() {
            self.change(rule, roles)
        } else {
            self.selectors[0].change(rule)
        }
    }

    fn take_roles(&mut self, names: Vec<Key>, roles: &Roles) {
        let held = names.iter().filter_map(|name| roles.get(name));
        self.of_roles = held.flat_map(|role| role.selectors.clone()).collect();
        self.roles = names;
    }

    /// The selectors of the user and of the roles.
    pub fn all_selectors(&self) -> impl Iterator<Item = &Selector> {
        self.selectors.iter().chain(&self.of_roles)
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

    pub fn has_role(&self, name: &[u8]) -> bool {
        self.roles.iter().any(|role| **role == *name)
    }

    pub fn is_unlimited(&self) -> bool {
        self.all_selectors().any(Selector::is_unlimited)
    }

    pub fn list_flags(&self) -> Vec<&'static str> {
        let flags = [["off", "on"][usize::from(self.is_on)], "nopass"];
        flags[..1 + usize::from(self.is_open)].into()
    }

    pub fn describe(&self) -> Vec<u8> {
        let flags = self.list_flags().into_iter().map(|flag| flag.into());
        let hashes = self.passwords.iter().map(|hash| format!("#{hash}").into());
        let roles = (!self.roles.is_empty()).then(|| {
            let names = self.roles.iter().map(|name| &**name);
            [b"role=", &*names.collect::<Vec<_>>().join(&b',')].concat()
        });
        let parts = flags.chain(hashes).chain(once(self.describe_rights()));
        parts.chain(roles).collect::<Vec<Vec<u8>>>().join(&b' ')
    }

    fn describe_rights(&self) -> Vec<u8> {
        let others = self.selectors[1..].iter();
        let others = others.map(|other| [b"(", &*other.describe(), b")"].concat());
        let parts = once(self.selectors[0].describe()).chain(others);
        parts.collect::<Vec<_>>().join(&b' ')
    }
}

fn read_roles(names: &[u8], roles: &Roles) -> Outcome<Vec<Key>> {
    let mut read = Vec::<Key>::new();
    for name in names.split(|byte| *byte == b',') {
        (!name.is_empty()).then_some(()).ok_or(WRONG_RULE)?;
        roles.get(name).ok_or(NO_ROLE)?;
        if !read.iter().any(|known| **known == *name) {
            read.push(name.into());
        }
    }
    Ok(read)
}

/// A selector may come in several words, which are joined here. The error is its first word.
pub fn join_selectors(words: &[Key]) -> Result<Vec<Vec<u8>>, &Key> {
    let mut rules = Vec::new();
    let mut rest = words.iter();
    while let Some(word) = rest.next() {
        let mut rule = word.to_vec();
        while rule.starts_with(b"(") && !rule.ends_with(b")") {
            rule.push(b' ');
            rule.extend(&**rest.next().ok_or(word)?);
        }
        rules.push(rule);
    }
    Ok(rules)
}

fn describe_open(kind: &str, word: &Key) -> Vec<u8> {
    let start = format!("Unmatched parenthesis in {kind} starting at '");
    [start.as_bytes(), &*shorten(word, word.len()), b"'."].concat()
}

fn describe_error(command: &str, rule: &[u8], error: &str) -> Vec<u8> {
    let start = format!("Error in ACL {command} modifier '");
    let end = format!("': {error}");
    [
        start.as_bytes(),
        &*shorten(rule, rule.len()),
        end.as_bytes(),
    ]
    .concat()
}

fn reply_error(error: &[u8]) -> Vec<u8> {
    [b"-ERR ", error, b"\r\n"].concat()
}

pub fn make_role(
    name: &[u8],
    before: Option<&User>,
    words: &[Key],
    roles: &Roles,
) -> Result<User, Vec<u8>> {
    let rules = join_selectors(words);
    let rules = rules.map_err(|word| describe_open("selector definition", word))?;
    let mut role = before.cloned().unwrap_or_else(|| User::new(name));
    for rule in rules {
        let changed = role.change_role(&rule, roles);
        changed.map_err(|error| describe_error("SETROLE", &rule, error))?;
    }
    Ok(role)
}

/// Returns the users that have the role, with their new rights.
pub fn change_role(name: &[u8], words: &[Key]) -> Result<Vec<Arc<User>>, Vec<u8>> {
    check_role_name(name).map_err(|error| reply_error(error.as_bytes()))?;
    let mut roles = hold(&ROLES);
    let before = roles.get(name).map(|role| &**role);
    let role = make_role(name, before, words, &roles).map_err(|error| reply_error(&error))?;
    roles.insert(name.into(), Arc::new(role));
    let mut users = hold(&USERS);
    let mut changed = Vec::new();
    for user in users.values_mut().filter(|user| user.has_role(name)) {
        let held = user.roles.clone();
        Arc::make_mut(user).take_roles(held, &roles);
        changed.push(user.clone());
    }
    VERSION.fetch_add(1, Relaxed);
    Ok(changed)
}

/// Returns the names that are gone. The user default is always there.
pub fn replace(mut known: Known) -> BTreeSet<Key> {
    let default = || Arc::new(User::make_default());
    known.users.entry(DEFAULT.into()).or_insert_with(default);
    let mut roles = hold(&ROLES);
    let mut users = hold(&USERS);
    let before = mem::replace(&mut *users, known.users);
    *roles = known.roles;
    VERSION.fetch_add(1, Relaxed);
    let names = before.into_keys();
    names.filter(|name| !users.contains_key(name)).collect()
}

/// Removes none of the roles if one of them is in use.
pub fn remove_roles(names: &[Key]) -> Result<i64, Vec<u8>> {
    let mut roles = hold(&ROLES);
    let users = hold(&USERS);
    let is_used = |name: &&Key| users.values().any(|user| user.has_role(name));
    if let Some(name) = names.iter().find(is_used) {
        let end = b"' is assigned to one or more users. Remove it from them first.\r\n";
        return Err([b"-ERR Role '", &**name, end].concat());
    }
    let removed = names.iter().filter(|name| roles.remove(&***name).is_some());
    Ok(removed.count() as i64)
}

pub fn find_role(name: &[u8]) -> Option<Arc<User>> {
    hold(&ROLES).get(name).cloned()
}

pub fn list_roles() -> Vec<Arc<User>> {
    hold(&ROLES).values().cloned().collect()
}

/// One line for each role and each user.
pub fn describe_all() -> Vec<Vec<u8>> {
    let roles = list_roles().into_iter();
    let roles = roles.map(|role| [b"role ", &*role.name, b" ", &*role.describe_rights()].concat());
    let users = list().into_iter();
    let users = users.map(|user| [b"user ", &*user.name, b" ", &*user.describe()].concat());
    roles.chain(users).collect()
}

/// A text that is the same as long as all rules are the same.
pub fn digest() -> String {
    let mut sums = [0; 8];
    for line in describe_all() {
        let added = add_up(&line);
        sums.iter_mut()
            .zip(added)
            .for_each(|(sum, added)| *sum ^= added);
    }
    show(sums)
}

/// Returns the changed user.
pub fn change(name: &[u8], words: &[Key]) -> Result<Arc<User>, Vec<u8>> {
    if !is_free(name) {
        return Err("-ERR Usernames can't contain spaces or null characters\r\n".into());
    }
    let rules = join_selectors(words);
    let rules = rules.map_err(|word| reply_error(&describe_open("acl selector", word)))?;
    let roles = hold(&ROLES);
    let mut users = hold(&USERS);
    let before = users.get(name).map(|user| (**user).clone());
    let mut user = before.unwrap_or_else(|| User::new(name));
    for rule in rules {
        let changed = user.change(&rule, &roles);
        changed.map_err(|error| reply_error(&describe_error("SETUSER", &rule, error)))?;
    }
    let user = Arc::new(user);
    users.insert(name.into(), user.clone());
    VERSION.fetch_add(1, Relaxed);
    Ok(user)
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

pub fn is_open() -> bool {
    find_default().is_open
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
