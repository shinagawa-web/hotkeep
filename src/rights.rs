use std::ptr;

use crate::clients::Client;
use crate::users::{READ, Selector, User, WRITE};
use crate::{Key, commands, descriptions, scan};

const FREE_COMMANDS: [&str; 4] = ["auth", "hello", "quit", "reset"];
const WRITING: [&str; 3] = ["insert", "delete", "update"];

#[derive(PartialEq, PartialOrd)]
enum Kind {
    Command,
    Key,
    Channel,
}

/// The right that is missing for a command.
pub struct Denied<'a> {
    kind: Kind,
    place: usize,
    name: String,
    word: &'a [u8],
}

struct Needed<'a> {
    name: String,
    request: &'a [Key],
    keys: Vec<(&'a Key, u8)>,
    channels: &'a [Key],
    is_pattern: bool,
}

fn read_rights(flags: &str) -> u8 {
    let mut flags = flags.split('+');
    flags.fold(0, |rights, flag| match flag {
        "access" => rights | READ,
        _ if WRITING.contains(&flag) => rights | WRITE,
        _ => rights,
    })
}

impl<'a> Needed<'a> {
    fn read(request: &'a [Key]) -> Needed<'a> {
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
            || known.any(|(pattern, given)| {
                given & rights == rights && scan::matches(pattern, key)
            })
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
    pub fn check<'a>(&self, request: &'a [Key]) -> Result<(), Denied<'a>> {
        let needed = Needed::read(request);
        let mut nearest = None::<Denied>;
        for selector in &self.selectors {
            let Err(denied) = selector.check(&needed) else {
                return Ok(());
            };
            let is_nearer = |before: &Denied| {
                (&denied.kind, denied.place) > (&before.kind, before.place)
            };
            if nearest.as_ref().is_none_or(is_nearer) {
                nearest = Some(denied);
            }
        }
        nearest.map_or(Ok(()), Err)
    }

    pub fn allows_channel(&self, channel: &[u8], is_pattern: bool) -> bool {
        let mut selectors = self.selectors.iter();
        selectors.any(|selector| selector.allows_channel(channel, is_pattern))
    }

    fn sorts_by_all_keys(&self, request: &[Key]) -> bool {
        let needed = Needed::read(request);
        let mut selectors = self.selectors.iter();
        selectors.any(|selector| selector.reads_all_keys() && selector.check(&needed).is_ok())
    }

    fn explain_command(&self, denied: &Denied) -> Vec<u8> {
        let end = format!(" has no permissions to run the '{}' command", denied.name);
        [b"User ", &*self.name, end.as_bytes()].concat()
    }

    /// Names the key or the channel too.
    pub fn explain(&self, denied: &Denied) -> Vec<u8> {
        let end: &[u8] = match denied.kind {
            Kind::Command => return self.explain_command(denied),
            Kind::Key => b"' key",
            Kind::Channel => b"' channel",
        };
        let middle = b" has no permissions to access the '";
        [b"User ", &*self.name, middle, denied.word, end].concat()
    }
}

fn explain(user: &User, denied: &Denied) -> Vec<u8> {
    match denied.kind {
        Kind::Command => user.explain_command(denied),
        Kind::Key => "No permissions to access a key".into(),
        Kind::Channel => "No permissions to access a channel".into(),
    }
}

fn find_denied(client: &Client, request: &[Key]) -> Option<Vec<u8>> {
    let is_checked = !client.is_unlimited;
    let denied = is_checked.then(|| client.user.check(request).err())??;
    Some(explain(&client.user, &denied))
}

/// The error for a command that the client may not run.
pub fn refuse(client: &Client, name: &[u8], request: &[Key]) -> Option<Vec<u8>> {
    if client.is_unlimited {
        return None;
    }
    if commands::find(name).is_none() && !name.starts_with(b"HOTKEEP") {
        return None;
    }
    let wrong = commands::find_mistake(name, request);
    wrong.or_else(|| refuse_waiting(&client.user, request))
}

pub fn refuse_waiting(user: &User, request: &[Key]) -> Option<Vec<u8>> {
    let denied = user.check(request).err()?;
    Some([b"-NOPERM ", &*explain(user, &denied), b"\r\n"].concat())
}

/// The error in place of the reply when the right was lost after the command was queued.
pub fn refuse_queued(client: &Client, request: &[Key]) -> Option<String> {
    let is_checked = !client.is_unlimited;
    let denied = is_checked.then(|| client.user.check(request).err())??;
    let reason = match denied.kind {
        Kind::Command => "no permission to execute the command or subcommand",
        Kind::Key => "no permission to touch the specified keys",
        Kind::Channel => "no permission to access one of the channels used as arguments",
    };
    Some(format!(
        "-NOPERM ACLs rules changed between the moment the transaction was accumulated and the \
         EXEC call. This command is no longer allowed for the following reason: {reason}\r\n"
    ))
}

pub fn refuse_in_script(client: &Client, request: &[Key]) -> Option<String> {
    let reason = find_denied(client, request)?;
    let reason = String::from_utf8_lossy(&reason);
    Some(format!("ERR ACL failure in script: {reason}"))
}

/// SORT reads keys that it does not name, so their patterns need the right to read all keys.
pub fn refuse_sort(client: &Client, name: &[u8], request: &[Key]) -> Option<String> {
    let is_sort = matches!(name, b"SORT" | b"SORT_RO") && request.len() > 1;
    if client.is_unlimited || !is_sort || client.user.sorts_by_all_keys(request) {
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
