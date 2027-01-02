use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use crate::clients::{Client, Listed};
use crate::measures::{LOG_LENGTH, SETTINGS, hold};
use crate::rights::{Denied, Kind};
use crate::sorted_set::reply_score;
use crate::users::{self, User};
use crate::{Key, NOT_A_NUMBER, Outcome, WRONG_LOGIN, bulk, now, parse_number, write_integer};

pub const AT_TOP: &str = "toplevel";
pub const IN_MULTI: &str = "multi";
pub const IN_LUA: &str = "lua";
const SHOWN: usize = 10;
const COMPARED: usize = 10;
const SAME_FOR: i64 = 60_000;
const FIELDS: i64 = 10;
/// The reasons in the order of INFO, each with its name there and in ACL LOG.
const REASONS: [(&str, &str); 5] = [
    ("auth", "auth"),
    ("cmd", "command"),
    ("key", "key"),
    ("channel", "channel"),
    ("db", "database"),
];
const LOGIN: usize = 0;

static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
static LOG: Mutex<Log> = Mutex::new(Log {
    next: 0,
    entries: VecDeque::new(),
});

struct Log {
    next: u64,
    entries: VecDeque<Entry>,
}

#[derive(Clone)]
struct Entry {
    id: u64,
    count: i64,
    reason: usize,
    context: &'static str,
    object: Key,
    user: Key,
    client: String,
    created: i64,
    updated: i64,
}

impl Entry {
    fn is_like(&self, other: &Entry) -> bool {
        self.reason == other.reason
            && self.context == other.context
            && other.updated - self.updated <= SAME_FOR
            && self.object == other.object
            && self.user == other.user
    }

    fn show(&self, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
        let (start, length) = [(b'*', FIELDS * 2), (b'%', FIELDS)][usize::from(protocol == 3)];
        write_integer(start, length, replies);
        bulk(b"count", replies)?;
        write_integer(b':', self.count, replies);
        let texts = [
            ("reason", REASONS[self.reason].1.as_bytes()),
            ("context", self.context.as_bytes()),
            ("object", &self.object),
            ("username", &self.user),
        ];
        for (name, text) in texts {
            bulk(name.as_bytes(), replies)?;
            bulk(text, replies)?;
        }
        bulk(b"age-seconds", replies)?;
        let age = (now() - self.updated) as f64 / 1000.0;
        reply_score(Some(age), protocol, replies)?;
        bulk(b"client-info", replies)?;
        bulk(self.client.as_bytes(), replies)?;
        let numbers = [
            ("entry-id", self.id as i64),
            ("timestamp-created", self.created),
            ("timestamp-last-updated", self.updated),
        ];
        for (name, number) in numbers {
            bulk(name.as_bytes(), replies)?;
            write_integer(b':', number, replies);
        }
        Some(())
    }
}

fn add(listed: &Listed, reason: usize, context: &'static str, object: &[u8], user: &[u8]) {
    COUNTS[reason].fetch_add(1, Relaxed);
    let most = SETTINGS[LOG_LENGTH].get() as usize;
    let client = listed.describe();
    let time = now();
    let mut log = hold(&LOG);
    let mut entry = Entry {
        id: log.next,
        count: 1,
        reason,
        context,
        object: object.into(),
        user: user.into(),
        client,
        created: time,
        updated: time,
    };
    let mut recent = log.entries.iter().take(COMPARED);
    let known = recent.position(|known| known.is_like(&entry));
    match known.and_then(|place| log.entries.remove(place)) {
        Some(known) => {
            entry.id = known.id;
            entry.count += known.count;
            entry.created = known.created;
        }
        None => log.next += 1,
    }
    log.entries.push_front(entry);
    log.entries.truncate(most);
}

pub fn note(listed: &Listed, user: &User, denied: &Denied, context: &'static str) {
    let reason = match denied.kind {
        Kind::Command => 1,
        Kind::Key => 2,
        Kind::Channel => 3,
        Kind::Database => 4,
    };
    add(listed, reason, context, denied.object(), &user.name);
}

pub fn log_in(
    client: &Client,
    command: &str,
    login: &[Key],
    context: &'static str,
) -> Outcome<Arc<User>> {
    let found = users::log_in(login);
    if found.as_ref().err() == Some(&WRONG_LOGIN) {
        let name = login.split_last().and_then(|(_, before)| before.first());
        let name = name.map_or(&b"default"[..], |name| name);
        add(&client.listed, LOGIN, context, command.as_bytes(), name);
    }
    found
}

pub fn run(option: Option<&Key>, protocol: i64, replies: &mut Vec<u8>) -> Outcome<Option<()>> {
    if option.is_some_and(|option| option.eq_ignore_ascii_case(b"RESET")) {
        hold(&LOG).entries.clear();
        replies.extend(b"+OK\r\n");
        return Ok(Some(()));
    }
    let count = match option {
        Some(count) => parse_number(count, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?,
        None => SHOWN as i64,
    };
    let log = hold(&LOG);
    let entries: Vec<_> = log.entries.iter().take(count.max(0) as usize).collect();
    write_integer(b'*', entries.len() as i64, replies);
    Ok(entries
        .iter()
        .try_for_each(|entry| entry.show(protocol, replies)))
}

/// The fields of INFO. A certificate is never refused, as there is no TLS.
pub fn describe() -> Vec<(String, String)> {
    let counts = REASONS.iter().zip(&COUNTS);
    let counts = counts.map(|((name, _), count)| (*name, count.load(Relaxed)));
    let mut fields: Vec<_> = counts.collect();
    fields.insert(fields.len() - 1, ("tls_cert", 0));
    let fields = fields.into_iter();
    let fields =
        fields.map(|(name, count)| (format!("acl_access_denied_{name}"), count.to_string()));
    fields.collect()
}
