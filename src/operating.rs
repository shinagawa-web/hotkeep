use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::iter;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use crate::blocking::TOO_LONG;
use crate::clients::{self, Client};
use crate::ending::{self, Ending};
use crate::measures::{self, SETTINGS, SPIKED, Spike, hold};
use crate::saving::{self, After, Saving};
use crate::valkey_format::SKIPS_SUMS;
use crate::{
    ERROR_LIMIT, Key, Locks, NEVER, NOT_A_NUMBER, Outcome, PASSWORD, SYNTAX_ERROR, Value, bulk,
    bulks, calls, channels, cluster, commands, config_file, digests, events, hash_key, help,
    importing, keys, latency_graph, limits, listening, lock_shard, log_file, lzf, missing, now,
    order, parse_number, pid_file, read_memory_limit, read_memory_policy, replicas, set_kind,
    settings, shorten, show_text, slot_stats, source, tracking, users, uses, valkey_format,
    wrong_number, zone,
};

pub static DEBUG_ALLOWED: OnceLock<()> = OnceLock::new();
static REMOVES_EXPIRED: AtomicBool = AtomicBool::new(true);
static IN_SCRIPTS: AtomicBool = AtomicBool::new(false);
pub static IS_PAUSED: AtomicBool = AtomicBool::new(false);
pub static FREES_LATER: AtomicBool = AtomicBool::new(true);
pub static DELETES_LATER: AtomicBool = AtomicBool::new(true);

const MANY: usize = usize::MAX;
const POPULATE_LIMIT: i64 = 100_000_000;
const NO_DEBUG: &str = "-ERR DEBUG command not allowed. Start the server with \
    --enable-debug-command yes to allow it.\r\n";
const SWITCH: [&str; 2] = ["no", "yes"];
const NO_TYPE: &str =
    "-ERR type should be one of the following: slow, large-request, large-reply\r\n";
const BAD_COUNT: &str = "-ERR count should be greater than or equal to -1\r\n";
const NO_MONITOR: &str = "-ERR MONITOR isn't allowed for DENY BLOCKING client\r\n";
const NO_FILE: &str =
    "-ERR WAITAOF cannot be used when numlocal is set but appendonly is disabled.\r\n";
const BAD_LOCAL: &str = "-ERR value is out of range, value must between 0 and 1\r\n";
const BAD_REPLICAS: &str = "-ERR value is out of range, value must between 0 and 2147483647\r\n";
const BAD_TIMEOUT: &str = "-ERR timeout is not an integer or out of range\r\n";
const NEGATIVE_TIMEOUT: &str = "-ERR timeout is negative\r\n";
const NO_KEY: &str = "-ERR no such key\r\n";
const NO_KIND: &str = "-ERR Wrong protocol type name. Please use one of the following: \
    string|integer|double|bignum|null|array|set|map|attrib|push|verbatim|true|false\r\n";
const NO_PUSH: &str = "-ERR RESP2 is not supported by this command\r\n";
const ATTRIBUTE: &str = "|1\r\n$14\r\nkey-popularity\r\n*2\r\n$7\r\nkey:123\r\n:90\r\n";
const AFTER_ATTRIBUTE: &str = "$39\r\nSome real reply following the attribute\r\n";
const WITH_PUSH: &str = "$40\r\nSome real reply following the push reply\r\n\
    >2\r\n$16\r\nserver-cpu-usage\r\n:42\r\n";
const BIG_NUMBER: &str = "1234567999999999999999999999999999999";
const WRONG_CHANNELS: &str = "argument(s) must be one of the following: allchannels, resetchannels";
const OTHER_SETTINGS: &[&str] = &[
    "acl-pubsub-default",
    zone::SETTING,
    "cluster-allow-pubsubshard-when-down",
    "cluster-allow-reads-when-down",
    "cluster-allow-replica-migration",
    "cluster-forward-requests",
    limits::OUTPUT,
    cluster::MEMORY_SETTING,
    "cluster-require-full-coverage",
    "cluster-slave-no-failover",
    "cluster-slave-validity-factor",
    "cluster-slot-stats-enabled",
    "import-mode",
    calls::TRACKING,
    calls::PERCENTILES,
    "lazyfree-lazy-expire",
    "lazyfree-lazy-server-del",
    log_file::LEVEL,
    "lazyfree-lazy-user-del",
    "lua-time-limit",
    "masterauth",
    "masteruser",
    "maxmemory",
    "maxmemory-policy",
    "min-slaves-max-lag",
    "min-slaves-to-write",
    "notify-keyspace-events",
    "primaryauth",
    "primaryuser",
    "priority-subnets",
    "protected-mode",
    valkey_format::SETTING,
    lzf::SETTING,
    "repl-ping-slave-period",
    "replica-announced",
    "replica-ignore-maxmemory",
    "replica-read-only",
    "replica-serve-stale-data",
    "requirepass",
    "save",
    "slave-priority",
    "slave-announce-ip",
    "slave-announce-port",
    "slave-ignore-maxmemory",
    "slave-read-only",
    ending::SIGNALS[0],
    ending::SIGNALS[1],
    "slave-serve-stale-data",
    "slowlog-log-slower-than",
    "slowlog-max-len",
    source::SETTING,
    "repl-disable-tcp-nodelay",
    "lazyfree-lazy-user-flush",
    "stop-writes-on-bgsave-error",
    order::SETTING,
];

pub const FIXED_SETTINGS: [&str; 4] = ["appendonly", "cluster-databases", "daemonize", "databases"];
const KEPT_SETTINGS: [(&str, &str); 1] = [("appendonly", "argument must be 'no'")];
const WRONG_POINTS: &str = "Invalid save parameters";
const IMMUTABLE: &str = "can't set immutable config";
const PROTECTED: &str = "can't set protected config";
const REFUSED_SETTINGS: &[(&str, &str)] = &[
    ("aclfile", IMMUTABLE),
    ("cluster-databases", IMMUTABLE),
    ("daemonize", IMMUTABLE),
    ("databases", IMMUTABLE),
    ("dbfilename", PROTECTED),
    ("dir", PROTECTED),
    (log_file::SETTING, IMMUTABLE),
    (pid_file::SETTING, IMMUTABLE),
    (valkey_format::SUMS_SETTING, IMMUTABLE),
    ("replicaof", IMMUTABLE),
    ("slaveof", IMMUTABLE),
    ("tcp-backlog", IMMUTABLE),
    ("unixsocket", IMMUTABLE),
    ("unixsocketgroup", IMMUTABLE),
    ("unixsocketperm", IMMUTABLE),
];

pub fn removal_time() -> i64 {
    let now = now();
    let removes = REMOVES_EXPIRED.load(Relaxed) && !replicas::leaves_ended();
    [NEVER, now][usize::from(removes)]
}

fn loads_again(word: &Key) -> bool {
    word.eq_ignore_ascii_case(b"RELOAD") || word.eq_ignore_ascii_case(b"LOADAOF")
}

pub fn is_open_to_scripts(name: &[u8], request: &[Key]) -> bool {
    name == b"DEBUG" && !request.iter().any(loads_again) && IN_SCRIPTS.load(Relaxed)
}

pub fn check(name: &[u8], request: &[Key]) -> Result<(), Vec<u8>> {
    let subcommand = request.get(1).map(|word| word.to_ascii_uppercase());
    let subcommand = subcommand.unwrap_or_default();
    let lengths = match (name, &*subcommand) {
        (_, b"") if request.len() == 1 => return Ok(()),
        (b"SLOWLOG", b"HELP" | b"LEN" | b"RESET")
        | (b"LATENCY", b"DOCTOR" | b"HELP" | b"LATEST")
        | (b"COMMANDLOG", b"HELP")
        | (b"MODULE", b"HELP" | b"LIST")
        | (b"HOTKEYS", b"GET" | b"HELP" | b"RESET") => 2..=2,
        (b"COMMANDLOG", b"GET") => 4..=4,
        (b"COMMANDLOG", b"LEN" | b"RESET") | (b"LATENCY", b"GRAPH" | b"HISTORY") => 3..=3,
        (b"SLOWLOG", b"GET") | (b"LATENCY", b"HISTOGRAM" | b"RESET") => 2..=MANY,
        (b"SLOWLOG" | b"LATENCY" | b"MODULE" | b"HOTKEYS" | b"COMMANDLOG", _) => {
            let shown = shorten(&request[1], ERROR_LIMIT);
            let start = b"-ERR unknown subcommand '";
            return Err([start, &*shown, b"'. Try ", name, b" HELP.\r\n"].concat());
        }
        _ => return Ok(()),
    };
    let mut error = Vec::new();
    wrong_number(&[name, b"|", &subcommand].concat(), &mut error);
    lengths.contains(&request.len()).then_some(()).ok_or(error)
}

pub fn run(
    name: &[u8],
    request: &[Key],
    client: &mut Client,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let (_, lengths, _) = commands::find(name)?;
    if !lengths.contains(&request.len()) {
        wrong_number(name, replies);
        return Some(());
    }
    let start = replies.len();
    let answered = check(name, request).and_then(|()| {
        let words = &request[1..];
        match name {
            _ if commands::is_help(name, request) => help::write(name, replies).ok_or(""),
            b"SLOWLOG" if words.len() > 2 => return Err(refuse_get(&words[0])),
            b"SLOWLOG" => slow_log(words, replies),
            b"COMMANDLOG" => command_log(words, replies),
            b"LATENCY" => latency(words, client.protocol, replies),
            b"HOTKEYS" => hot_keys(words, client.protocol, replies),
            b"MODULE" => bulks('*', 0, [""; 0].iter(), replies).ok_or(""),
            b"MONITOR" => monitor(client, held.in_multi, replies),
            b"SHUTDOWN" => {
                Ending::read(words, replies).map(|ending| client.ending = ending.map(Box::new))
            }
            b"SAVE" => {
                Saving::start(After::Reply).map(|saving| client.saving = Some(Box::new(saving)))
            }
            b"BGSAVE" => saving::save_behind(words, &mut client.saving, held.in_multi, replies),
            b"BGREWRITEAOF" => {
                replies.extend(b"+Background append only file rewriting started\r\n");
                Ok(())
            }
            b"LOLWUT" => show_version(words, client.protocol, replies),
            b"WAITAOF" => wait_for_file(words, replies),
            _ => debug(words, client.protocol, held, replies),
        }
        .map_err(|error| error.as_bytes().to_vec())
    });
    if let Err(error) = answered {
        replies.truncate(start);
        replies.extend(error);
    }
    Some(())
}

pub fn is_changeable(name: &str) -> bool {
    SETTINGS.iter().any(|setting| setting.name == name)
        || cluster::TEXT_SETTINGS.contains(&name)
        || OTHER_SETTINGS.contains(&name)
}

fn unknown_setting(name: &[u8]) -> String {
    format!(
        "-ERR Unknown option or number of arguments for CONFIG SET - '{}'\r\n",
        String::from_utf8_lossy(&shorten(name, ERROR_LIMIT))
    )
}

fn refuse_setting(name: &str, reason: &str) -> String {
    let start = "-ERR CONFIG SET failed (possibly related to argument";
    format!("{start} '{name}') - {reason}\r\n")
}

fn find_kept(name: &str) -> Option<&'static str> {
    let mut kept = KEPT_SETTINGS.iter();
    kept.find_map(|(known, reason)| (*known == name).then_some(*reason))
}

fn refuse_repeats(pairs: &[Key]) -> Result<(), String> {
    let is_even = pairs.len().is_multiple_of(2);
    is_even.then_some(()).ok_or(SYNTAX_ERROR)?;
    let mut before = Vec::new();
    for pair in pairs.chunks(2) {
        let shown = String::from_utf8_lossy(&pair[0]);
        let name = shown.to_lowercase();
        let mut refused = REFUSED_SETTINGS.iter();
        if let Some((_, reason)) = refused.find(|(known, _)| *known == name) {
            return Err(refuse_setting(&shown, reason));
        }
        let is_known = is_changeable(&name) || listening::SETTINGS.contains(&&*name);
        if !is_known && find_kept(&name).is_none() {
            return Err(unknown_setting(&pair[0]));
        }
        let error = refuse_setting(&shown, "duplicate parameter");
        let is_new = !before.contains(&name);
        is_new.then_some(()).ok_or(error)?;
        before.push(name);
    }
    Ok(())
}

pub fn show_switch(switch: &AtomicBool) -> String {
    SWITCH[usize::from(switch.load(Relaxed))].into()
}

pub fn change_settings(pairs: &[Key], held: &mut Locks) -> Result<(), String> {
    refuse_repeats(pairs)?;
    let mut changes = Vec::new();
    let (mut password, mut memory_limit, mut memory_policy) = (None, None, None);
    let (mut starts_with_channels, mut output) = (None, None);
    let (mut chosen, mut imports, mut preferred, mut logins) = (None, None, None, Vec::new());
    let (mut frees_later, mut points, mut deletes_later) = (None, None, None);
    let (mut switches, mut texts) = (Vec::new(), Vec::new());
    let (mut counts_slots, mut is_relaxed, mut named) = (None, None, None);
    let (mut is_timed, mut percentiles, mut level) = (None, None, None);
    let (mut origin, mut link_memory, mut locale) = (None, None, None);
    let mut packing = None;
    let mut listeners = listening::Change::default();
    let mut endings = Vec::new();
    for pair in pairs.chunks(2) {
        let name = String::from_utf8_lossy(&pair[0]).to_lowercase();
        let value = pair.get(1);
        let start = format!("-ERR CONFIG SET failed (possibly related to argument '{name}') - ");
        if name == "maxmemory" {
            let limit = value.and_then(|value| read_memory_limit(str::from_utf8(value).ok()?));
            let error = format!("{start}argument must be a memory value\r\n");
            memory_limit = Some(limit.ok_or(error)?);
            continue;
        }
        if name == cluster::MEMORY_SETTING
            && let Some(value) = value
        {
            let text = [&**value, b"0"][usize::from(value.is_empty())];
            let limit = str::from_utf8(text).ok().and_then(read_memory_limit);
            let error = format!("{start}argument must be a memory value\r\n");
            link_memory = Some(limit.ok_or(error)?);
            continue;
        }
        if name == "maxmemory-policy"
            && let Some(value) = value
        {
            let read = read_memory_policy(value);
            memory_policy = Some(read.map_err(|error| format!("{start}{error}\r\n"))?);
            continue;
        }
        if name == "notify-keyspace-events"
            && let Some(value) = value
        {
            let read = events::read(value);
            chosen = Some(read.map_err(|error| format!("{start}{error}\r\n"))?);
            continue;
        }
        if name == limits::OUTPUT
            && let Some(value) = value
        {
            let read = limits::read_output(value);
            output = Some(read.map_err(|error| format!("{start}{error}\r\n"))?);
            continue;
        }
        if name == "priority-subnets"
            && let Some(value) = value
        {
            let read = limits::read_preferred(value);
            preferred = Some(read.map_err(|error| format!("{start}{error}\r\n"))?);
            continue;
        }
        if name == "save" {
            let read = saving::read_points(value.as_slice());
            points = Some(read.ok_or(format!("{start}{WRONG_POINTS}\r\n"))?);
            continue;
        }
        if name == "import-mode"
            && let Some(value) = value
        {
            let read = cluster::read_switch(value);
            imports = Some(read.map_err(|error| format!("{start}{error}\r\n"))?);
            continue;
        }
        if name == slot_stats::SETTING
            && let Some(value) = value
        {
            let read = cluster::read_switch(value);
            counts_slots = Some(read.map_err(|error| format!("{start}{error}\r\n"))?);
            continue;
        }
        if name == calls::TRACKING
            && let Some(value) = value
        {
            let read = cluster::read_switch(value);
            is_timed = Some(read.map_err(|error| format!("{start}{error}\r\n"))?);
            continue;
        }
        if name == calls::PERCENTILES
            && let Some(value) = value
        {
            let read = calls::read_percentiles(value);
            percentiles = Some(read.map_err(|error| format!("{start}{error}\r\n"))?);
            continue;
        }
        if name == "lazyfree-lazy-expire"
            && let Some(value) = value
        {
            let read = cluster::read_switch(value);
            frees_later = Some(read.map_err(|error| format!("{start}{error}\r\n"))?);
            continue;
        }
        if name == "lazyfree-lazy-server-del"
            && let Some(value) = value
        {
            let read = cluster::read_switch(value);
            deletes_later = Some(read.map_err(|error| format!("{start}{error}\r\n"))?);
            continue;
        }
        if name == log_file::LEVEL
            && let Some(value) = value
        {
            let read = log_file::read_level(value);
            level = Some(read.map_err(|error| format!("{start}{error}\r\n"))?);
            continue;
        }
        if name == "acl-pubsub-default"
            && let Some(value) = value
        {
            let takes_all = value.eq_ignore_ascii_case(b"allchannels");
            let is_known = takes_all || value.eq_ignore_ascii_case(b"resetchannels");
            let error = format!("{start}{WRONG_CHANNELS}\r\n");
            starts_with_channels = Some(is_known.then_some(takes_all).ok_or(error)?);
            continue;
        }
        if listening::SETTINGS.contains(&&*name)
            && let Some(value) = value
        {
            let read = listeners.read(&name, value);
            read.map_err(|error| format!("{start}{error}\r\n"))?;
            continue;
        }
        let mut signals = ending::SIGNALS.iter();
        if let Some(setting) = signals.position(|known| *known == name)
            && let Some(value) = value
        {
            let read = ending::read_choice(value);
            endings.push((
                setting,
                read.map_err(|error| format!("{start}{error}\r\n"))?,
            ));
            continue;
        }
        if name == zone::SETTING {
            named = value;
            continue;
        }
        if name == source::SETTING {
            origin = value;
            continue;
        }
        if name == order::SETTING {
            locale = value;
            continue;
        }
        if name == valkey_format::SETTING
            && let Some(value) = value
        {
            let read = valkey_format::read_check(value);
            is_relaxed = Some(read.map_err(|error| format!("{start}{error}\r\n"))?);
            continue;
        }
        if name == lzf::SETTING
            && let Some(value) = value
        {
            let read = lzf::read_choice(value);
            packing = Some(read.map_err(|error| format!("{start}{error}\r\n"))?);
            continue;
        }
        if let Some(reason) = find_kept(&name) {
            let is_same = value.is_some_and(|value| config_file::is_fixed(&name, value));
            is_same
                .then_some(())
                .ok_or(format!("{start}{reason}\r\n"))?;
            continue;
        }
        if name == "requirepass" {
            password = value;
            continue;
        }
        if let Some(switch) = cluster::find_switch(settings::find_name(&name))
            && let Some(value) = value
        {
            let read = cluster::read_switch(value);
            switches.push((switch, read.map_err(|error| format!("{start}{error}\r\n"))?));
            continue;
        }
        let newer = settings::find_name(&name);
        if cluster::TEXT_SETTINGS.contains(&newer)
            && let Some(value) = value
        {
            let read = cluster::read_text(newer, value);
            texts.push(read.map_err(|error| format!("{start}{error}\r\n"))?);
            continue;
        }
        if replicas::LOGIN_SETTINGS.contains(&&*name)
            && let Some(value) = value
        {
            logins.push((name, value));
            continue;
        }
        let found = measures::find_setting(&name);
        let (setting, value) = found.zip(value).ok_or(unknown_setting(&pair[0]))?;
        let read = setting.read(value);
        let read = read.map_err(|error| format!("{start}{error}\r\n"))?;
        changes.push((setting, read));
    }
    if let Some((setting, count)) = changes
        .iter()
        .find(|(setting, _)| setting.name == "maxclients")
    {
        limits::check(setting, *count)?;
    }
    let before = order::show();
    if let Some(locale) = locale {
        let error = |reason| refuse_setting(order::SETTING, reason);
        order::choose(locale).map_err(error)?;
    }
    listeners
        .make(password.map(|password| &**password))
        .map_err(|(name, reason)| {
            let _ = order::choose(before.as_bytes());
            refuse_setting(&name, reason)
        })?;
    if let Some(limit) = memory_limit {
        keys::change_memory_limit(limit, held).ok_or("")?;
    }
    if let Some(limit) = link_memory {
        cluster::LINK_MEMORY.store(limit, Relaxed);
    }
    if let Some(policy) = memory_policy {
        uses::follow(policy);
    }
    if let Some(chosen) = chosen {
        events::choose(chosen);
    }
    if let Some(output) = output {
        limits::follow_output(output);
    }
    if let Some(preferred) = preferred {
        limits::prefer(preferred);
    }
    if let Some(imports) = imports {
        importing::switch(imports);
    }
    if let Some(is_timed) = is_timed {
        measures::change_flag(measures::UNTIMED, !is_timed);
    }
    if let Some(percentiles) = percentiles {
        calls::choose_percentiles(percentiles);
    }
    if let Some(frees_later) = frees_later {
        FREES_LATER.store(frees_later, Relaxed);
    }
    if let Some(deletes_later) = deletes_later {
        DELETES_LATER.store(deletes_later, Relaxed);
    }
    if let Some(level) = level {
        log_file::choose(level);
    }
    if let Some(points) = points {
        saving::set_points(points);
    }
    if let Some(takes_all) = starts_with_channels {
        users::STARTS_WITH_CHANNELS.store(takes_all, Relaxed);
    }
    if let Some(is_on) = counts_slots {
        slot_stats::switch(is_on);
    }
    if let Some(origin) = origin {
        source::change(origin);
    }
    if let Some(zone) = named {
        zone::change(zone);
    }
    if let Some(is_relaxed) = is_relaxed {
        valkey_format::relax(is_relaxed);
    }
    if let Some(packing) = packing {
        lzf::choose(packing);
    }
    if let Some(password) = password {
        *hold(&PASSWORD) = password.to_vec();
        users::set_password(password);
    }
    for (name, value) in logins {
        replicas::set_login(&name, value);
    }
    changes
        .iter()
        .for_each(|(setting, value)| setting.set(*value));
    for (switch, is_on) in switches {
        switch.set(is_on);
    }
    for (setting, chosen) in endings {
        ending::choose(setting, chosen);
    }
    texts.into_iter().for_each(cluster::set_text);
    cluster::follow_settings(held);
    tracking::forget_some();
    Ok(())
}

pub fn takes_all(name: &[u8], request: &[Key]) -> bool {
    let is_limit = |pair: &[Key]| pair[0].eq_ignore_ascii_case(b"maxmemory");
    let is_named = |name: &[u8]| request[1].eq_ignore_ascii_case(name);
    name == b"DEBUG" && (is_named(b"DIGEST") || loads_again(&request[1]))
        || name == b"CONFIG"
            && request[1].eq_ignore_ascii_case(b"SET")
            && request[2..].chunks(2).any(is_limit)
}

fn refuse_get(subcommand: &[u8]) -> Vec<u8> {
    let start = b"-ERR unknown subcommand or wrong number of arguments for '";
    [start, subcommand, b"'. Try SLOWLOG HELP.\r\n"].concat()
}

fn read_log_count(count: &[u8]) -> Outcome<i64> {
    parse_number(count, -1..=i64::MAX).ok_or(BAD_COUNT)
}

fn show_log(kind: usize, count: i64, replies: &mut Vec<u8>) -> Outcome<()> {
    let logs = measures::logs();
    let entries = &logs[kind].entries;
    let count = entries.len().min(count as usize);
    write!(replies, "*{count}\r\n").map_err(|_| "")?;
    for entry in entries.iter().take(count) {
        let (id, time, value) = (entry.id, entry.time, entry.value);
        write!(replies, "*6\r\n:{id}\r\n:{time}\r\n:{value}\r\n").map_err(|_| "")?;
        let arguments = &entry.arguments;
        bulks('*', arguments.len(), arguments.iter(), replies).ok_or("")?;
        bulk(entry.address.as_bytes(), replies).ok_or("")?;
        bulk(&entry.client, replies).ok_or("")?;
    }
    Ok(())
}

fn change_log(kind: usize, subcommand: &[u8], replies: &mut Vec<u8>) -> Outcome<()> {
    let entries = &mut measures::logs()[kind].entries;
    if subcommand.eq_ignore_ascii_case(b"LEN") {
        return write!(replies, ":{}\r\n", entries.len()).map_err(|_| "");
    }
    entries.clear();
    replies.extend(b"+OK\r\n");
    Ok(())
}

fn slow_log(words: &[Key], replies: &mut Vec<u8>) -> Outcome<()> {
    if words[0].eq_ignore_ascii_case(b"GET") {
        let count = words.get(1).map_or(b"10".as_slice(), |count| count);
        return show_log(0, read_log_count(count)?, replies);
    }
    change_log(0, &words[0], replies)
}

fn command_log(words: &[Key], replies: &mut Vec<u8>) -> Outcome<()> {
    let kinds = ["slow", "large-request", "large-reply"];
    let count = match words {
        [_, count, _] => Some(read_log_count(count)?),
        _ => None,
    };
    let given = &words[words.len() - 1];
    let mut known = kinds.iter();
    let kind = known.position(|kind| given.eq_ignore_ascii_case(kind.as_bytes()));
    let kind = kind.ok_or(NO_TYPE)?;
    match count {
        Some(count) => show_log(kind, count, replies),
        None => change_log(kind, &words[0], replies),
    }
}

fn map(count: usize, protocol: i64) -> String {
    let (kind, size) = [('*', 2), ('%', 1)][usize::from(protocol == 3)];
    format!("{kind}{}\r\n", count * size)
}

fn latency(words: &[Key], protocol: i64, replies: &mut Vec<u8>) -> Outcome<()> {
    let subcommand = words[0].to_ascii_uppercase();
    if subcommand == b"HISTOGRAM" {
        return histograms(&words[1..], protocol, replies);
    }
    let mut spiked = hold(&SPIKED);
    let names = &words[1..];
    let is_named = |event: &str| names.iter().any(|name| **name == *event.as_bytes());
    match &*subcommand {
        b"DOCTOR" => show_text(&count_spikes(&spiked), protocol, replies).ok_or(""),
        b"GRAPH" => {
            let Some((event, spikes)) = spiked.iter_mut().find(|(event, _)| is_named(event)) else {
                replies.extend(b"-ERR No samples available for event '");
                replies.extend([&shorten(&names[0], ERROR_LIMIT)[..], b"'\r\n"].concat());
                return Ok(());
            };
            let graph = latency_graph::draw(event, spikes.make_contiguous(), now() as u64 / 1000);
            show_text(&graph, protocol, replies).ok_or("")
        }
        b"RESET" => {
            let before = spiked.len();
            spiked.retain(|event, _| !names.is_empty() && !is_named(event));
            write!(replies, ":{}\r\n", before - spiked.len()).map_err(|_| "")
        }
        b"HISTORY" => {
            let named = spiked.iter().filter(|(event, _)| is_named(event));
            let shown: Vec<_> = named.flat_map(|(_, spikes)| spikes).collect();
            write!(replies, "*{}\r\n", shown.len()).map_err(|_| "")?;
            for (time, millis) in shown {
                write!(replies, "*2\r\n:{time}\r\n:{millis}\r\n").map_err(|_| "")?;
            }
            Ok(())
        }
        _ => {
            write!(replies, "*{}\r\n", spiked.len()).map_err(|_| "")?;
            let mut events = spiked.iter();
            events.try_for_each(|(event, spikes)| show_latest(event, spikes, replies))
        }
    }
}

fn count_spikes(spiked: &BTreeMap<&str, VecDeque<Spike>>) -> String {
    let commands = spiked.get("command").map_or(0, VecDeque::len);
    let others = spiked.iter().filter(|(event, _)| **event != "command");
    let others = others.map(|(event, spikes)| format!("{} of {event}.\n", spikes.len()));
    let others = others.collect::<String>();
    format!("{commands} slow commands were noted.\n{others}")
}

fn show_latest(event: &str, spikes: &VecDeque<Spike>, replies: &mut Vec<u8>) -> Outcome<()> {
    let (time, last) = spikes.back().ok_or("")?;
    let times = spikes.iter().map(|(_, millis)| *millis);
    let (most, count) = (times.clone().fold(0, u64::max), spikes.len());
    let sum = times.sum::<u64>();
    replies.extend(b"*6\r\n");
    bulk(event.as_bytes(), replies).ok_or("")?;
    let numbers = format!(":{time}\r\n:{last}\r\n:{most}\r\n:{sum}\r\n:{count}\r\n");
    replies.extend(numbers.into_bytes());
    Ok(())
}

fn histograms(names: &[Key], protocol: i64, replies: &mut Vec<u8>) -> Outcome<()> {
    let is_wanted = |name: &[u8]| {
        let container = name.split(|byte| *byte == b'|').next();
        let mut parts = [name].into_iter().chain(container);
        parts.any(|part| names.iter().any(|wanted| wanted.eq_ignore_ascii_case(part)))
    };
    let found = calls::list_times(|name| names.is_empty() || is_wanted(name));
    replies.extend(map(found.len(), protocol).into_bytes());
    for (name, counts) in found {
        bulk(&name, replies).ok_or("")?;
        let calls = counts.iter().sum::<u64>();
        let filled = counts.iter().filter(|count| **count > 0).count();
        let (outer, inner) = (map(2, protocol), map(filled, protocol));
        write!(
            replies,
            "{outer}$5\r\ncalls\r\n:{calls}\r\n$14\r\nhistogram_usec\r\n{inner}"
        )
        .map_err(|_| "")?;
        let mut sum = 0;
        for (bucket, count) in counts.iter().enumerate().filter(|(_, count)| **count > 0) {
            sum += count;
            write!(replies, ":{}\r\n:{sum}\r\n", 1_u64 << bucket).map_err(|_| "")?;
        }
    }
    Ok(())
}

fn hot_keys(words: &[Key], protocol: i64, replies: &mut Vec<u8>) -> Outcome<()> {
    match &*words[0].to_ascii_uppercase() {
        b"RESET" => {
            measures::forget_hot_keys(&(0..usize::MAX));
            replies.extend(b"+OK\r\n");
        }
        _ => {
            let keys = measures::hot_keys();
            write!(replies, "*{}\r\n", keys.len()).map_err(|_| "")?;
            for ((database, key), count) in keys {
                write!(replies, "{}$3\r\nkey\r\n", map(3, protocol)).map_err(|_| "")?;
                bulk(&key, replies).ok_or("")?;
                let end = format!("$2\r\ndb\r\n:{database}\r\n$3\r\nqps\r\n:{count}\r\n");
                replies.extend(end.into_bytes());
            }
        }
    }
    Ok(())
}

fn monitor(client: &mut Client, in_multi: bool, replies: &mut Vec<u8>) -> Outcome<()> {
    (!in_multi).then_some(()).ok_or(NO_MONITOR)?;
    channels::start_monitor(client);
    replies.extend(b"+OK\r\n");
    Ok(())
}

fn show_version(words: &[Key], protocol: i64, replies: &mut Vec<u8>) -> Outcome<()> {
    let is_chosen = words
        .first()
        .is_some_and(|word| word.eq_ignore_ascii_case(b"VERSION"));
    let numbers = words.iter().skip(usize::from(is_chosen));
    let are_numbers = numbers
        .map(|word| parse_number(word, i64::MIN..=i64::MAX))
        .all(|number| number.is_some());
    are_numbers.then_some(()).ok_or(NOT_A_NUMBER)?;
    let text = concat!("Hotkeep ver. ", env!("CARGO_PKG_VERSION"), "\n");
    show_text(text, protocol, replies).ok_or("")
}

pub fn read_wait_time(text: &[u8]) -> Outcome<i64> {
    let time = parse_number(text, i64::MIN..=i64::MAX).ok_or(BAD_TIMEOUT)?;
    (time >= 0).then_some(()).ok_or(NEGATIVE_TIMEOUT)?;
    let is_reached = time <= i64::MAX - now();
    is_reached.then_some(time).ok_or(TOO_LONG)
}

fn read_up_to(text: &[u8], most: i32, error: &'static str) -> Outcome<usize> {
    let number = parse_number(text, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
    let is_allowed = (0..=i64::from(most)).contains(&number);
    is_allowed.then_some(number as usize).ok_or(error)
}

pub fn read_wait_count(text: &[u8]) -> Outcome<usize> {
    read_up_to(text, i32::MAX, BAD_REPLICAS)
}

fn wait_for_file(words: &[Key], replies: &mut Vec<u8>) -> Outcome<()> {
    let local = read_up_to(&words[0], 1, BAD_LOCAL)?;
    read_wait_count(&words[1])?;
    read_wait_time(&words[2])?;
    (local == 0).then_some(()).ok_or(NO_FILE)?;
    replies.extend(b"*2\r\n:0\r\n:0\r\n");
    Ok(())
}

fn debug(words: &[Key], protocol: i64, held: &mut Locks, replies: &mut Vec<u8>) -> Outcome<()> {
    DEBUG_ALLOWED.get().ok_or(NO_DEBUG)?;
    let subcommand = words[0].to_ascii_uppercase();
    match (&*subcommand, &words[1..]) {
        (b"DIGEST", []) => return digests::show_all(held, replies),
        (b"PROTECT-CLIENT", [id]) => {
            let id = str::from_utf8(id).ok().and_then(|id| id.parse().ok());
            let client = clients::find(id.ok_or("-ERR Invalid client id\r\n")?);
            client.ok_or("-ERR No such client\r\n")?.protect();
            replies.extend(b"+OK\r\n");
            return Ok(());
        }
        (b"SWEEP-TRACKING-TABLE", []) => {
            tracking::sweep_all();
            replies.extend(b"+OK\r\n");
            return Ok(());
        }
        (b"CLUSTERLINK", [kill, direction, node]) if kill.eq_ignore_ascii_case(b"KILL") => {
            let ended = cluster::end_links(direction, node);
            replies.extend(ended.err().unwrap_or("+OK\r\n".into()).into_bytes());
            return Ok(());
        }
        (b"DIGEST-VALUE", keys) => return digests::show(keys, held, replies),
        (b"REPLICATE", request @ [_, ..]) => {
            replicate(request, held)?;
            replies.extend(b"+OK\r\n");
            return Ok(());
        }
        (b"RELOAD" | b"LOADAOF", options) => {
            let count = options.len() * usize::from(subcommand == b"RELOAD");
            saving::reload(&options[..count], held)?;
            replies.extend(b"+OK\r\n");
            return Ok(());
        }
        _ => {}
    }
    let word = words.get(1).ok_or(SYNTAX_ERROR)?;
    match &*subcommand {
        b"PROTOCOL" => return show_kind(word, protocol, replies),
        b"OBJECT" => return describe(word, held, replies),
        b"SLEEP" => {
            let seconds = str::from_utf8(word).ok().and_then(|text| text.parse().ok());
            let time = Duration::try_from_secs_f64(seconds.unwrap_or_default());
            measures::sleep_for_all(time.unwrap_or_default());
        }
        b"DROP-CLUSTER-PACKET-FILTER" => {
            let kind = parse_number(word, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
            cluster::drop_messages(kind);
        }
        b"CLOSE-CLUSTER-LINK-ON-PACKET-DROP" => cluster::close_at_drops(**word != *b"0"),
        b"PAUSE-CRON" => IS_PAUSED.store(**word != *b"0", Relaxed),
        b"SET-DISABLE-DENY-SCRIPTS" => IN_SCRIPTS.store(**word != *b"0", Relaxed),
        b"SET-SKIP-CHECKSUM-VALIDATION" => SKIPS_SUMS.store(**word != *b"0", Relaxed),
        b"POPULATE" => populate(word, &words[2..], held)?,
        _ => {
            let is_known = subcommand == b"SET-ACTIVE-EXPIRE";
            is_known.then_some(()).ok_or(SYNTAX_ERROR)?;
            REMOVES_EXPIRED.store(**word != *b"0", Relaxed);
        }
    }
    replies.extend(b"+OK\r\n");
    Ok(())
}

fn replicate(request: &[Key], held: &mut Locks) -> Outcome<()> {
    let name = request[0].to_ascii_uppercase();
    commands::find_shards(&name, request).ok_or(SYNTAX_ERROR)?;
    let rest = request[1..].iter().map(|word| &**word);
    let words: Vec<_> = iter::once(&*name).chain(rest).collect();
    held.note(&words);
    Ok(())
}

fn populate(count: &[u8], options: &[Key], held: &mut Locks) -> Outcome<()> {
    let count = parse_number(count, 0..=POPULATE_LIMIT).ok_or(NOT_A_NUMBER)?;
    let prefix = options.first().map_or(b"key".as_slice(), |prefix| prefix);
    let size = options.get(1).map_or(b"0".as_slice(), |size| size);
    let size = parse_number(size, 0..=POPULATE_LIMIT).ok_or(NOT_A_NUMBER)? as usize;
    for number in 0..count {
        let key: Key = [prefix, format!(":{number}").as_bytes()].concat().into();
        let mut value = format!("value:{number}").into_bytes();
        value.resize([value.len(), size][usize::from(size > 0)], 0);
        let hash = hash_key(&key);
        let mut table = lock_shard(hash, held).ok_or("")?;
        if table.get(hash, &key).is_none() {
            table.insert(hash, key, Value::Text(value.into()), NEVER);
        }
    }
    Ok(())
}

fn describe(key: &[u8], held: &mut Locks, replies: &mut Vec<u8>) -> Outcome<()> {
    let hash = hash_key(key);
    let table = lock_shard(hash, held).ok_or("")?;
    let position = table.find(hash, key).ok_or(NO_KEY)?;
    let item = &table.rows.items[position];
    let (encoding, memory) = (item.encoding(), item.memory());
    let used = item.used.load(Relaxed);
    let start = format!("+Value refcount:1 encoding:{encoding} serializedlength:{memory}");
    replies.extend(format!("{start} lru:{used}\r\n").into_bytes());
    Ok(())
}

fn show_kind(kind: &[u8], protocol: i64, replies: &mut Vec<u8>) -> Outcome<()> {
    let is_new = protocol == 3;
    let choose = |old: &str, new: &str| [old, new][usize::from(is_new)].to_string();
    let text = match &*kind.to_ascii_lowercase() {
        b"string" => "$11\r\nHello World\r\n".into(),
        b"integer" => ":12345\r\n".into(),
        b"double" => choose("$5\r\n3.141\r\n", ",3.141\r\n"),
        b"array" => "*3\r\n:0\r\n:1\r\n:2\r\n".into(),
        b"true" => choose(":1\r\n", "#t\r\n"),
        b"false" => choose(":0\r\n", "#f\r\n"),
        b"set" => format!("{}3\r\n:0\r\n:1\r\n:2\r\n", set_kind(protocol)),
        b"map" => {
            let (no, yes) = (choose(":0", "#f"), choose(":1", "#t"));
            let start = map(3, protocol);
            format!("{start}:0\r\n{no}\r\n:1\r\n{yes}\r\n:2\r\n{no}\r\n")
        }
        b"bignum" => choose(
            &format!("$37\r\n{BIG_NUMBER}\r\n"),
            &format!("({BIG_NUMBER}\r\n"),
        ),
        b"attrib" => [choose("", ATTRIBUTE), AFTER_ATTRIBUTE.into()].concat(),
        b"push" => is_new.then_some(WITH_PUSH).ok_or(NO_PUSH)?.into(),
        b"verbatim" => {
            return show_text("This is a verbatim\nstring", protocol, replies).ok_or("");
        }
        kind => {
            (kind == b"null").then_some(()).ok_or(NO_KIND)?;
            missing(protocol, replies);
            String::new()
        }
    };
    replies.extend(text.into_bytes());
    Ok(())
}
