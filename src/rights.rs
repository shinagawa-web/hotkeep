use std::ptr;

use crate::clients::{Client, Listed};
use crate::users::{READ, Selector, User, WRITE, has_category};
use crate::{Key, commands, database_count, descriptions, parse_number, refusals, scan};

const FREE_COMMANDS: [&str; 4] = ["auth", "hello", "quit", "reset"];
const WRITING: [&str; 3] = ["insert", "delete", "update"];
const USES_KEYS: [&str; 3] = ["keyspace", "read", "write"];

#[derive(Clone, Copy, PartialEq, PartialOrd)]
pub enum Kind {
    Database,
    Command,
    Key,
    Channel,
}

/// What was refused and where, for the log.
pub type Place = (usize, &'static str);

/// The right that is missing for a command.
pub struct Denied<'a> {
    pub kind: Kind,
    place: usize,
    name: String,
    word: &'a [u8],
}

impl Denied<'_> {
    /// What the log names: the command, or the word that is refused.
    pub fn object(&self) -> &[u8] {
        match self.kind {
            Kind::Command => self.name.as_bytes(),
            Kind::Database if self.place == 0 => self.name.as_bytes(),
            _ => self.word,
        }
    }
}

struct Needed<'a> {
    name: String,
    request: &'a [Key],
    keys: Vec<(&'a Key, u8)>,
    channels: &'a [Key],
    is_pattern: bool,
    databases: Vec<(usize, &'a Key)>,
}

fn read_database(word: &Key) -> Option<(usize, &Key)> {
    let last = database_count() as i64 - 1;
    Some((parse_number(word, 0..=last)? as usize, word))
}

/// The databases that the words of a command name. None if the words are wrong.
fn read_databases<'a>(name: &str, request: &'a [Key]) -> Option<Vec<(usize, &'a Key)>> {
    let words = match name {
        "select" => &request[1..],
        "swapdb" => &request[1..],
        "move" => &request[2..],
        _ => {
            let mut rest = request.get(3..)?;
            let mut found = Vec::new();
            while let [option, after @ ..] = rest {
                rest = after;
                if !option.eq_ignore_ascii_case(b"REPLACE") {
                    option.eq_ignore_ascii_case(b"DB").then_some(())?;
                    found.push(read_database(rest.split_off_first()?)?);
                }
            }
            return Some(found);
        }
    };
    words.iter().map(read_database).collect()
}

/// The databases that a command uses, each with the word to blame.
fn find_databases<'a>(name: &str, request: &'a [Key], own: usize) -> Vec<(usize, &'a Key)> {
    let first = &request[0];
    let uses_keys = || {
        let group = descriptions::find_group(name);
        let categories = group.map_or("", |[_, categories, _]| categories);
        let mut wanted = USES_KEYS.iter();
        wanted.any(|wanted| has_category(categories, wanted))
            || descriptions::find_key_flags(name).is_some()
    };
    match name {
        "flushall" => (0..database_count()).map(|one| (one, first)).collect(),
        "select" | "swapdb" => read_databases(name, request).unwrap_or_default(),
        "copy" | "move" => {
            let named = read_databases(name, request).unwrap_or_default();
            named.into_iter().chain([(own, first)]).collect()
        }
        "exec" if request.len() == 1 => Vec::new(),
        _ if uses_keys() => vec![(own, first)],
        _ => Vec::new(),
    }
}

fn read_rights(flags: &str) -> u8 {
    flags.split('+').fold(0, |rights, flag| match flag {
        "access" => rights | READ,
        _ if WRITING.contains(&flag) => rights | WRITE,
        _ => rights,
    })
}

impl<'a> Needed<'a> {
    fn read(request: &'a [Key], database: usize) -> Needed<'a> {
        let upper = request[0].to_ascii_uppercase();
        let name = commands::show_name(&upper, request);
        let name = String::from_utf8_lossy(&name).into_owned();
        let changed = commands::find_changed_flags(request).map(|flags| [flags; 2]);
        let flags = changed.or_else(|| descriptions::find_key_flags(&name));
        let [first, others] = flags.unwrap_or_default().map(read_rights);
        let keys = commands::list_keys(request).unwrap_or_default().into_iter();
        let keys = keys.enumerate();
        let keys = keys.map(|(number, key)| (key, [first, others][usize::from(number > 0)]));
        let channels = match &*upper {
            b"PUBLISH" | b"SPUBLISH" => &request[1..2],
            b"SUBSCRIBE" | b"SSUBSCRIBE" | b"PSUBSCRIBE" => &request[1..],
            _ => &[],
        };
        Needed {
            databases: find_databases(&name, request, database),
            name,
            request,
            keys: keys.collect(),
            channels,
            is_pattern: upper == b"PSUBSCRIBE",
        }
    }

    fn deny(&self, kind: Kind, word: &'a Key) -> Denied<'a> {
        let mut words = self.request.iter();
        let place = words.position(|one| ptr::eq(one, word));
        Denied {
            kind,
            place: place.unwrap_or_default(),
            name: self.name.clone(),
            word,
        }
    }
}

impl Selector {
    fn allows_key(&self, key: &[u8], rights: u8) -> bool {
        let mut known = self.keys.iter();
        self.takes_all_keys
            || known.any(|(pattern, given)| given & rights == rights && scan::matches(pattern, key))
    }

    fn allows_channel(&self, channel: &[u8], is_pattern: bool) -> bool {
        let mut known = self.channels.iter();
        self.takes_all_channels
            || known.any(|pattern| match is_pattern {
                true => **pattern == *channel,
                false => scan::matches(pattern, channel),
            })
    }

    fn check<'a>(&self, needed: &Needed<'a>) -> Result<(), Denied<'a>> {
        let mut databases = needed.databases.iter();
        if let Some((_, word)) = databases.find(|(one, _)| !self.allows_database(*one)) {
            return Err(needed.deny(Kind::Database, word));
        }
        let name = &*needed.name;
        if !FREE_COMMANDS.contains(&name) && !self.allows(name, needed.request.get(1)) {
            return Err(needed.deny(Kind::Command, &needed.request[0]));
        }
        let mut keys = needed.keys.iter();
        if let Some((key, _)) = keys.find(|(key, rights)| !self.allows_key(key, *rights)) {
            return Err(needed.deny(Kind::Key, key));
        }
        let mut channels = needed.channels.iter();
        match channels.find(|channel| !self.allows_channel(channel, needed.is_pattern)) {
            Some(channel) => Err(needed.deny(Kind::Channel, channel)),
            None => Ok(()),
        }
    }

    fn reads_all_keys(&self) -> bool {
        let mut known = self.keys.iter();
        self.takes_all_keys
            || known.any(|(pattern, given)| **pattern == *b"*" && given & READ == READ)
    }
}

impl User {
    /// If no selector allows the command, tells what the one lacks that comes closest.
    pub fn check<'a>(&self, request: &'a [Key], database: usize) -> Result<(), Denied<'a>> {
        let needed = Needed::read(request, database);
        let mut nearest = None::<Denied>;
        for selector in self.all_selectors() {
            let Err(denied) = selector.check(&needed) else {
                return Ok(());
            };
            let is_nearer =
                |before: &Denied| (&denied.kind, denied.place) > (&before.kind, before.place);
            if nearest.as_ref().is_none_or(is_nearer) {
                nearest = Some(denied);
            }
        }
        nearest.map_or(Ok(()), Err)
    }

    pub fn allows_channel(&self, channel: &[u8], is_pattern: bool) -> bool {
        let mut selectors = self.all_selectors();
        selectors.any(|selector| selector.allows_channel(channel, is_pattern))
    }

    fn sorts_by_all_keys(&self, request: &[Key], database: usize) -> bool {
        let needed = Needed::read(request, database);
        let mut selectors = self.all_selectors();
        selectors.any(|selector| selector.reads_all_keys() && selector.check(&needed).is_ok())
    }

    fn explain_command(&self, denied: &Denied) -> Vec<u8> {
        let end = format!(" has no permissions to run the '{}' command", denied.name);
        [b"User ", &*self.name, end.as_bytes()].concat()
    }

    /// Names the key, the channel or the database too.
    pub fn explain(&self, denied: &Denied) -> Vec<u8> {
        let (middle, end) = match denied.kind {
            Kind::Command => return self.explain_command(denied),
            Kind::Key => ("the '", "' key"),
            Kind::Channel => ("the '", "' channel"),
            Kind::Database => ("database ", ""),
        };
        let middle = format!(" has no permissions to access {middle}");
        let parts = [&*self.name, middle.as_bytes(), denied.word, end.as_bytes()];
        [b"User ", &*parts.concat()].concat()
    }
}

fn explain(user: &User, denied: &Denied) -> Vec<u8> {
    match denied.kind {
        Kind::Command => user.explain_command(denied),
        Kind::Key => "No permissions to access a key".into(),
        Kind::Channel => "No permissions to access a channel".into(),
        Kind::Database => "No permissions to access database".into(),
    }
}

fn find_denied<'a>(
    client: &Client,
    request: &'a [Key],
    (database, context): Place,
) -> Option<Denied<'a>> {
    let is_checked = !client.is_unlimited;
    let denied = is_checked.then(|| client.user.check(request, database).err())??;
    refusals::note(&client.listed, &client.user, &denied, context);
    Some(denied)
}

/// The error for a command that the client may not run.
pub fn refuse(client: &Client, name: &[u8], request: &[Key], place: Place) -> Option<Vec<u8>> {
    if client.is_unlimited {
        return None;
    }
    if commands::find(name).is_none() && !name.starts_with(b"HOTKEEP") {
        return None;
    }
    if let Some(wrong) = commands::find_mistake(name, request) {
        return Some(wrong);
    }
    let denied = find_denied(client, request, place)?;
    Some([b"-NOPERM ", &*explain(&client.user, &denied), b"\r\n"].concat())
}

pub fn refuse_waiting(
    listed: &Listed,
    user: &User,
    request: &[Key],
    database: usize,
) -> Option<Vec<u8>> {
    let denied = user.check(request, database).err()?;
    refusals::note(listed, user, &denied, refusals::AT_TOP);
    Some([b"-NOPERM ", &*explain(user, &denied), b"\r\n"].concat())
}

/// The error in place of the reply when the right was lost after the command was queued.
pub fn refuse_queued(client: &Client, request: &[Key], database: usize) -> Option<String> {
    let denied = find_denied(client, request, (database, refusals::IN_MULTI))?;
    let reason = match denied.kind {
        Kind::Command => "no permission to execute the command or subcommand",
        Kind::Key => "no permission to touch the specified keys",
        Kind::Channel => "no permission to access one of the channels used as arguments",
        Kind::Database => "no permission",
    };
    Some(format!(
        "-NOPERM ACLs rules changed between the moment the transaction was accumulated and the \
         EXEC call. This command is no longer allowed for the following reason: {reason}\r\n"
    ))
}

pub fn refuse_in_script(client: &Client, request: &[Key], database: usize) -> Option<String> {
    let denied = find_denied(client, request, (database, refusals::IN_LUA))?;
    let reason = explain(&client.user, &denied);
    let reason = String::from_utf8_lossy(&reason);
    Some(format!("ERR ACL failure in script: {reason}"))
}

/// Whether the client could run the command, which is not noted.
pub fn may_run(client: &Client, request: &[Key], database: usize) -> bool {
    client.is_unlimited || client.user.check(request, database).is_ok()
}

/// SORT reads keys that it does not name, so their patterns need the right to read all keys.
pub fn refuse_sort(
    client: &Client,
    name: &[u8],
    request: &[Key],
    database: usize,
) -> Option<String> {
    let is_sort = matches!(name, b"SORT" | b"SORT_RO") && request.len() > 1;
    if client.is_unlimited || !is_sort || client.user.sorts_by_all_keys(request, database) {
        return None;
    }
    let mut rest = &request[2..];
    while let [option, after @ ..] = rest {
        let option = option.to_ascii_uppercase();
        let used = match (&*option, after) {
            (b"GET", [_, ..]) => break,
            (b"BY", [pattern, ..]) if pattern.contains(&b'*') => break,
            (b"BY" | b"STORE", _) => 1,
            (b"LIMIT", _) => 2,
            _ => 0,
        };
        rest = after.get(used..).unwrap_or_default();
    }
    let option = rest.first()?.to_ascii_uppercase();
    let option = String::from_utf8_lossy(&option);
    Some(format!(
        "-ERR {option} option of SORT denied due to insufficient ACL permissions.\r\n"
    ))
}
