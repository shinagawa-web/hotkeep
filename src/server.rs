use std::borrow::Cow;
use std::env;
use std::io::Write;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{LazyLock, OnceLock};
use std::time::SystemTime;

use crate::commands::{self, Command, KeyPlaces::*, NAMES};
use crate::slots::find_slot;
use crate::{
    CLOCK, ERROR_LIMIT, Item, Key, Locks, MEMORY_LIMIT, NOT_A_NUMBER, Outcome, POLICY,
    POLICY_NAMES, REMOVE_PAUSE, SYNTAX_ERROR, Table, bulk, bulks, calls, channels, cluster,
    config_file, counts, database_count, descriptions, documents, ending, events, functions,
    hash_key, help, importing, limits, listening, lock_shard, log_file, lzf, measures,
    memory_reports, missing, operating, order, parse_number, pid_file, replicas, saving, scan,
    scripts, settings, shorten, slot_commands, slot_stats, source, user_file, users, uses,
    valkey_format, wrong_number, zone,
};

const MANY: usize = usize::MAX;
const HIDDEN: &[u8] = b"key-load-delay";
const PATTERN_BYTES: &[u8] = b"*?[";
const OTHER_SETTINGS: &[&str] = &[
    "acl-pubsub-default",
    "aclfile",
    "appendonly",
    zone::SETTING,
    "bind",
    "cluster-allow-pubsubshard-when-down",
    "cluster-allow-reads-when-down",
    "cluster-allow-replica-migration",
    "cluster-announce-client-ipv4",
    "cluster-announce-client-ipv6",
    "cluster-announce-hostname",
    "cluster-announce-human-nodename",
    "cluster-announce-ip",
    limits::OUTPUT,
    "cluster-databases",
    "cluster-preferred-endpoint-type",
    "cluster-forward-requests",
    "cluster-replica-no-failover",
    cluster::MEMORY_SETTING,
    "cluster-require-full-coverage",
    "cluster-slave-no-failover",
    "cluster-slave-validity-factor",
    "cluster-slot-stats-enabled",
    "daemonize",
    "databases",
    "dbfilename",
    "dir",
    "import-mode",
    calls::TRACKING,
    calls::PERCENTILES,
    "lazyfree-lazy-expire",
    "lazyfree-lazy-server-del",
    log_file::LEVEL,
    "lazyfree-lazy-user-del",
    "lua-time-limit",
    "masteruser",
    "maxmemory",
    "maxmemory-policy",
    "min-slaves-max-lag",
    "min-slaves-to-write",
    "notify-keyspace-events",
    "port",
    "primaryuser",
    "priority-subnets",
    "protected-mode",
    valkey_format::SETTING,
    valkey_format::SUMS_SETTING,
    lzf::SETTING,
    "repl-ping-slave-period",
    "replica-announce-ip",
    "replica-announced",
    "replica-ignore-maxmemory",
    "replica-read-only",
    "replica-serve-stale-data",
    "replicaof",
    "save",
    "slave-priority",
    "slave-announce-ip",
    "slave-announce-port",
    "slave-ignore-maxmemory",
    "slave-read-only",
    ending::SIGNALS[0],
    ending::SIGNALS[1],
    "slave-serve-stale-data",
    "slaveof",
    "slowlog-log-slower-than",
    "slowlog-max-len",
    "repl-disable-tcp-nodelay",
    "lazyfree-lazy-user-flush",
    "stop-writes-on-bgsave-error",
    source::SETTING,
    "unixsocket",
    "unixsocketgroup",
    "unixsocketperm",
    pid_file::SETTING,
    log_file::SETTING,
    order::SETTING,
];
const NO_IDLE_TIME: &str = "-ERR An LFU maxmemory policy is selected, idle time not tracked. \
    Please note that when switching between policies at runtime LRU and LFU data \
    will take some time to adjust.\r\n";
const NO_FREQUENCY: &str = "-ERR An LFU maxmemory policy is not selected, access frequency not tracked. \
    Please note that when switching between policies at runtime LRU and LFU data \
    will take some time to adjust.\r\n";
const OBJECT_HELP: &str = "*15\r\n\
    +OBJECT <subcommand> [<arg> [value] [opt] ...]. Subcommands are:\r\n\
    +ENCODING <key>\r\n\
    +    Return the kind of internal representation used in order to store the value\r\n\
    +    associated with a <key>.\r\n\
    +FREQ <key>\r\n\
    +    Return the access frequency index of the <key>. The returned integer is\r\n\
    +    proportional to the logarithm of the recent access frequency of the key.\r\n\
    +IDLETIME <key>\r\n\
    +    Return the idle time of the <key>, that is the approximated number of\r\n\
    +    seconds elapsed since the last access to the key.\r\n\
    +REFCOUNT <key>\r\n\
    +    Return the number of references of the value associated with the specified\r\n\
    +    <key>.\r\n\
    +HELP\r\n\
    +    Print this help.\r\n";

static DESCRIBED: [OnceLock<Vec<u8>>; 2] = [const { OnceLock::new() }; 2];
static SETTING_NAMES: LazyLock<Vec<&str>> = LazyLock::new(|| {
    let measured = measures::SETTINGS.iter().map(|setting| setting.name);
    let mut names: Vec<_> = measured.chain(OTHER_SETTINGS.iter().copied()).collect();
    names.sort_unstable();
    names
});

impl Table {
    pub fn look_at(&self, key: &[u8]) -> Option<&Item> {
        self.unexpired_at(self.find(hash_key(key), key)?)
    }
}

pub fn check(name: &[u8], request: &[Key]) -> Result<(), Vec<u8>> {
    let [_, subcommand, ..] = request else {
        return Ok(());
    };
    let upper = subcommand.to_ascii_uppercase();
    let lengths = match (name, &*upper) {
        (b"ASKING" | b"LASTSAVE" | b"READONLY" | b"READWRITE" | b"TIME", _) => return Ok(()),
        (
            b"CLUSTER",
            b"BUMPEPOCH"
            | b"CANCELSLOTMIGRATIONS"
            | b"FLUSHSLOTS"
            | b"GETSLOTMIGRATIONS"
            | b"HELP"
            | b"INFO"
            | b"LINKS"
            | b"MYID"
            | b"MYSHARDID"
            | b"NODES"
            | b"SAVECONFIG"
            | b"SHARDS"
            | b"SLOTS",
        ) => 2..=2,
        (b"CLUSTER", b"FAILOVER" | b"RESET") => 2..=MANY,
        (
            b"CLUSTER",
            b"COUNT-FAILURE-REPORTS"
            | b"COUNTKEYSINSLOT"
            | b"FORGET"
            | b"KEYSLOT"
            | b"REPLICAS"
            | b"SET-CONFIG-EPOCH"
            | b"SLAVES",
        ) => 3..=3,
        (b"CLUSTER", b"ADDSLOTS" | b"DELSLOTS" | b"FLUSHSLOT" | b"REPLICATE" | b"SYNCSLOTS")
        | (b"COMMAND", b"GETKEYS" | b"GETKEYSANDFLAGS") => 3..=MANY,
        (b"CLUSTER", b"GETKEYSINSLOT") => 4..=4,
        (
            b"CLUSTER",
            b"ADDSLOTSRANGE" | b"DELSLOTSRANGE" | b"MEET" | b"MIGRATESLOTS" | b"SETSLOT"
            | b"SLOT-STATS",
        ) => 4..=MANY,
        (b"ACL", b"CAT") => 2..=MANY,
        (b"ACL", b"GENPASS" | b"LOG") => 2..=3,
        (b"ACL", b"GETROLE" | b"GETUSER") => 3..=3,
        (b"ACL", b"DELROLE" | b"DELUSER" | b"SETROLE" | b"SETUSER") => 3..=MANY,
        (b"ACL", b"DRYRUN") => 4..=MANY,
        (
            b"ACL",
            b"DIGEST" | b"HELP" | b"LIST" | b"LOAD" | b"ROLES" | b"SAVE" | b"USERS" | b"WHOAMI",
        )
        | (b"COMMAND", b"COUNT")
        | (b"COMMAND" | b"CONFIG" | b"MEMORY" | b"OBJECT" | b"PUBSUB", b"HELP")
        | (b"FUNCTION" | b"SCRIPT" | b"XGROUP" | b"XINFO", b"HELP")
        | (b"CONFIG", b"RESETSTAT" | b"REWRITE")
        | (b"MEMORY", b"DOCTOR" | b"MALLOC-STATS" | b"PURGE" | b"STATS")
        | (b"PUBSUB", b"NUMPAT") => 2..=2,
        (b"COMMAND", b"DOCS" | b"INFO" | b"LIST")
        | (b"FUNCTION", b"LIST")
        | (b"PUBSUB", b"CHANNELS" | b"NUMSUB" | b"SHARDCHANNELS" | b"SHARDNUMSUB") => 2..=MANY,
        (b"SCRIPT", b"KILL") | (b"FUNCTION", b"DUMP" | b"KILL" | b"STATS") => 2..=2,
        (b"SCRIPT" | b"FUNCTION", b"FLUSH") => 2..=MANY,
        (b"FUNCTION", b"LOAD" | b"RESTORE") => 3..=MANY,
        (b"SCRIPT", b"LOAD" | b"SHOW") | (b"FUNCTION", b"DELETE") => 3..=3,
        (b"SCRIPT", b"EXISTS") => 3..=MANY,
        (b"CONFIG", b"SET") => 4..=MANY,
        (b"CONFIG", b"GET" | b"INFO") | (b"MEMORY", b"USAGE") | (b"XINFO", b"STREAM") => 3..=MANY,
        (b"XGROUP", b"CREATE" | b"SETID") => 5..=MANY,
        (b"XGROUP", b"CREATECONSUMER" | b"DELCONSUMER") => 5..=5,
        (b"XGROUP", b"DESTROY") | (b"XINFO", b"CONSUMERS") => 4..=4,
        (b"XINFO", b"GROUPS") => 3..=3,
        (b"OBJECT", b"ENCODING" | b"FREQ" | b"IDLETIME" | b"REFCOUNT") => 3..=3,
        _ => {
            let shown = shorten(subcommand, ERROR_LIMIT);
            let start = b"-ERR unknown subcommand '";
            return Err([start, &*shown, b"'. Try ", name, b" HELP.\r\n"].concat());
        }
    };
    if lengths.contains(&request.len()) {
        return Ok(());
    }
    let mut error = Vec::new();
    wrong_number(&[name, b"|", &upper].concat(), &mut error);
    Err(error)
}

fn describe_key(
    subcommand: &[u8],
    key: &[u8],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let table = lock_shard(hash_key(key), held)?;
    let item = counts::found(table.look_at(key));
    let answer = match subcommand {
        b"ENCODING" => {
            match item {
                Some(item) => bulk(item.encoding().as_bytes(), replies)?,
                None => missing(protocol, replies),
            }
            return Some(());
        }
        b"IDLETIME" if uses::are_counted() => item.and(Some(NO_IDLE_TIME.into())),
        b"IDLETIME" => item.map(|item| {
            let pauses = CLOCK.load(Relaxed).saturating_sub(item.used.load(Relaxed));
            let idle = (REMOVE_PAUSE * pauses).as_secs() as i64 % uses::IDLE_TIMES;
            format!(":{idle}\r\n")
        }),
        b"REFCOUNT" => item.and(Some(":1\r\n".into())),
        _ if uses::are_counted() => item.map(|item| {
            let count = uses::count(item.used.load(Relaxed));
            format!(":{count}\r\n")
        }),
        _ => item.and(Some(NO_FREQUENCY.into())),
    };
    match answer {
        Some(answer) => replies.extend(answer.into_bytes()),
        None => missing(protocol, replies),
    }
    Some(())
}

fn check_samples(options: &[Key]) -> Outcome<()> {
    for option in options.chunks(2) {
        match option {
            [name, count] if name.eq_ignore_ascii_case(b"SAMPLES") => {
                let count = parse_number(count, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
                if count < 0 {
                    return Err(SYNTAX_ERROR);
                }
            }
            _ => return Err(SYNTAX_ERROR),
        }
    }
    Ok(())
}

fn memory(
    key: &[u8],
    options: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    if let Err(error) = check_samples(options) {
        replies.extend(error.as_bytes());
        return Some(());
    }
    let hash = hash_key(key);
    let table = lock_shard(hash, held)?;
    match table.find(hash, key) {
        Some(position) => write!(replies, ":{}\r\n", table.rows.items[position].memory()).ok()?,
        None => missing(protocol, replies),
    }
    Some(())
}

pub fn read_setting(name: &str) -> String {
    match name {
        "appendonly" | "daemonize" => "no".into(),
        "bind" => listening::show_addresses(),
        "cluster-allow-pubsubshard-when-down" => cluster::CHANNELS_WHEN_DOWN.show(),
        "cluster-allow-reads-when-down" => cluster::READS_WHEN_DOWN.show(),
        "cluster-allow-replica-migration" => cluster::JOINS_TAKERS.show(),
        "cluster-announce-client-ipv4" | "cluster-announce-client-ipv6" => cluster::show_seen(name),
        "cluster-announce-hostname" => cluster::show_name(),
        "cluster-announce-human-nodename" => cluster::show_title(),
        "cluster-announce-ip" => cluster::show_announced_address(),
        "cluster-databases" => "1".into(),
        "cluster-preferred-endpoint-type" => cluster::show_endpoint(),
        "cluster-forward-requests" => cluster::FORWARDS.show(),
        "cluster-replica-no-failover" | "cluster-slave-no-failover" => cluster::show_failover(),
        cluster::MEMORY_SETTING => cluster::LINK_MEMORY.load(Relaxed).to_string(),
        "cluster-require-full-coverage" => cluster::NEEDS_ALL_SLOTS.show(),
        "databases" => database_count().to_string(),
        "dbfilename" => saving::show_file(),
        "dir" => {
            let directory = env::current_dir().unwrap_or_default();
            directory.to_string_lossy().into()
        }
        calls::TRACKING => ["no", "yes"][usize::from(measures::is_timed())].into(),
        calls::PERCENTILES => calls::show_percentiles(),
        "lazyfree-lazy-expire" => operating::show_switch(&operating::FREES_LATER),
        "lazyfree-lazy-server-del" => operating::show_switch(&operating::DELETES_LATER),
        "lazyfree-lazy-user-del" => cluster::DELETES_LATER.show(),
        "masteruser" | "primaryuser" => replicas::show_user(),
        "maxmemory" => MEMORY_LIMIT.load(Relaxed).to_string(),
        "maxmemory-policy" => POLICY_NAMES[usize::from(POLICY.load(Relaxed))].into(),
        "aclfile" => user_file::find_path().cloned().unwrap_or_default(),
        "acl-pubsub-default" => {
            let takes_all = users::STARTS_WITH_CHANNELS.load(Relaxed);
            ["resetchannels", "allchannels"][usize::from(takes_all)].into()
        }
        "replicaof" | "slaveof" => {
            let primary = replicas::find_followed();
            primary.map_or_else(String::new, |(host, port)| format!("{host} {port}"))
        }
        slot_stats::SETTING => ["no", "yes"][usize::from(slot_stats::is_on())].into(),
        "import-mode" => ["no", "yes"][usize::from(importing::is_on())].into(),
        "notify-keyspace-events" => events::show(),
        "maxmemory-clients" => limits::show_client_memory(),
        log_file::LEVEL => log_file::show_level(),
        log_file::SETTING => log_file::show(),
        order::SETTING => order::show(),
        pid_file::SETTING => pid_file::show(),
        "port" => replicas::PORT.load(Relaxed).to_string(),
        "priority-subnets" => limits::show_preferred(),
        limits::OUTPUT => limits::show_output(),
        "protected-mode" => cluster::PROTECTS.show(),
        "replica-announce-ip" | "slave-announce-ip" => {
            String::from_utf8_lossy(&replicas::announced_host()).into()
        }
        "replica-announced" => cluster::IS_ANNOUNCED.show(),
        "replica-ignore-maxmemory" | "slave-ignore-maxmemory" => cluster::IGNORES_LIMIT.show(),
        "replica-read-only" | "slave-read-only" => cluster::READS_ONLY.show(),
        "replica-serve-stale-data" | "slave-serve-stale-data" => cluster::SERVES_STALE.show(),
        "save" => saving::show_points(),
        "shutdown-on-sigint" | "shutdown-on-sigterm" => ending::show_choice(name),
        "repl-disable-tcp-nodelay" => cluster::GATHERS_CHANGES.show(),
        "lazyfree-lazy-user-flush" => cluster::FLUSHES_LATER.show(),
        "stop-writes-on-bgsave-error" => cluster::STOPS_WRITES.show(),
        "unixsocket" | "unixsocketgroup" | "unixsocketperm" => listening::show_unix_socket(name),
        source::SETTING => source::show(),
        zone::SETTING => zone::show(),
        valkey_format::SUMS_SETTING => operating::show_switch(&valkey_format::WRITES_SUMS),
        valkey_format::SETTING => valkey_format::show_check(),
        lzf::SETTING => lzf::show(),
        _ => {
            let found = measures::find_setting(name);
            found.map_or_else(String::new, |setting| setting.get().to_string())
        }
    }
}

pub fn is_wanted(names: &[Key], setting: &str) -> bool {
    let setting = setting.as_bytes();
    names.iter().any(|name| {
        name.eq_ignore_ascii_case(setting)
            || setting != HIDDEN
                && name.iter().any(|byte| PATTERN_BYTES.contains(byte))
                && scan::matches(&name.to_ascii_lowercase(), setting)
    })
}

fn show_settings(names: &[Key], protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let found = SETTING_NAMES.iter().filter(|name| is_wanted(names, name));
    let found: Vec<_> = found
        .map(|name| [Cow::from(*name), read_setting(name).into()])
        .collect();
    let (kind, count) = match protocol {
        3 => ('%', found.len()),
        _ => ('*', found.len() * 2),
    };
    let found = found.iter().flatten().map(|text| text.as_bytes());
    bulks(kind, count, found, replies)
}

fn time(replies: &mut Vec<u8>) -> Option<()> {
    let time = SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default();
    let time = scripts::frozen_time().unwrap_or(time);
    let parts = [time.as_secs(), time.subsec_micros().into()];
    bulks('*', 2, parts.iter().map(u64::to_string), replies)
}

fn describe_command(
    name: &str,
    (_, lengths, places): Command,
    protocol: i64,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let least = *lengths.start() as i64;
    let length = if *lengths.end() == MANY {
        -least
    } else {
        least
    };
    let (first, last, step) = match places {
        Nothing | AllShards | NotInMulti | Counted | CountedPairs | TimeoutAndCounted
        | AfterStreams | OfSubcommand => (0, 0, 0),
        First | FirstAndStored | Sorted | TargetAndCounted => (1, 1, 1),
        Second => (2, 2, 1),
        FirstTwo => (1, 2, 1),
        Migrated => (3, 3, 1),
        All | AllNotInMulti => (1, -1, 1),
        AllAfterFirst => (2, -1, 1),
        AllButLast => (1, -2, 1),
        EverySecond => (1, -1, 2),
    };
    descriptions::write(name, [length, first, last, step], protocol, replies)
}

fn describe_commands(
    names: impl ExactSizeIterator<Item = impl AsRef<[u8]>>,
    protocol: i64,
    replies: &mut Vec<u8>,
) -> Option<()> {
    write!(replies, "*{}\r\n", names.len()).ok()?;
    for name in names {
        let name = String::from_utf8_lossy(name.as_ref()).to_ascii_lowercase();
        let command = commands::find(name.to_ascii_uppercase().as_bytes());
        match (command, descriptions::find_subcommand(&name)) {
            (Some(command), _) => describe_command(&name, command, protocol, replies)?,
            (_, Some(found)) => descriptions::write_subcommand(found, protocol, replies)?,
            _ => missing(protocol, replies),
        }
    }
    Some(())
}

fn find_names(filter: &[Key]) -> Outcome<Vec<&'static str>> {
    let names = descriptions::list_names();
    let (by, kind, wanted) = match filter {
        [] => return Ok(names.map(|(name, _)| name).collect()),
        [by, kind, wanted] => (by, kind, wanted.to_ascii_lowercase()),
        _ => return Err(SYNTAX_ERROR),
    };
    let has_category = |categories: &str| {
        let mut categories = categories.split(' ');
        categories.any(|category| category.as_bytes() == wanted)
    };
    let is_wanted: &dyn Fn(&str, &str) -> bool =
        match (&*by.to_ascii_uppercase(), &*kind.to_ascii_uppercase()) {
            (b"FILTERBY", b"ACLCAT") => &|_, categories| has_category(categories),
            (b"FILTERBY", b"PATTERN") => &|name, _| scan::matches(&wanted, name.as_bytes()),
            (b"FILTERBY", b"MODULE") => return Ok(Vec::new()),
            _ => return Err(SYNTAX_ERROR),
        };
    let found = names.filter(|(name, [_, categories, _])| is_wanted(name, categories));
    Ok(found.map(|(name, _)| name).collect())
}

fn show_keys_and_flags(words: &[Key], protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    match commands::show_keys(words) {
        Ok(keys) => {
            let name = commands::show_name(&words[0].to_ascii_uppercase(), words);
            let name = String::from_utf8_lossy(&name);
            let changed = commands::find_changed_flags(words);
            descriptions::write_keys(&name, changed, &keys, protocol, replies)?;
        }
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

fn describe_all(protocol: i64, replies: &mut Vec<u8>) {
    let described = &DESCRIBED[usize::from(protocol == 3)];
    let all = described.get_or_init(|| {
        let mut all = Vec::new();
        describe_commands(NAMES.iter(), protocol, &mut all);
        all.shrink_to_fit();
        all
    });
    replies.extend_from_slice(all);
}

pub fn run(
    name: &[u8],
    request: &[Key],
    protocol: i64,
    is_v6: bool,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    if let Err(error) = check(name, request) {
        replies.extend(error);
        return Some(());
    }
    let subcommand = request.get(1).map(|word| word.to_ascii_uppercase());
    match (name, &*subcommand.unwrap_or_default(), request) {
        (b"TIME", _, [_]) => time(replies)?,
        (b"LASTSAVE", _, [_]) => write!(replies, ":{}\r\n", saving::last_time()).ok()?,
        (b"OBJECT", b"HELP", _) => replies.extend(OBJECT_HELP.as_bytes()),
        (b"CLUSTER", b"HELP", _) if !cluster::is_on() => {
            replies.extend(cluster::DISABLED.as_bytes())
        }
        (_, b"HELP", _) if commands::is_help(name, request) => help::write(name, replies)?,
        (b"READONLY" | b"READWRITE", _, [_]) => replies.extend(b"+OK\r\n"),
        (b"CLUSTER", b"KEYSLOT", [_, _, key]) => write!(replies, ":{}\r\n", find_slot(key)).ok()?,
        (b"ASKING", _, [_]) if cluster::is_on() => replies.extend(b"+OK\r\n"),
        (b"ASKING", _, [_]) => replies.extend(cluster::DISABLED.as_bytes()),
        (b"CLUSTER", b"FLUSHSLOT", [_, word, words @ ..]) if cluster::is_on() => {
            slot_commands::flush(word, words, held, replies)?
        }
        (b"CLUSTER", b"SLOT-STATS", [_, word, words @ ..]) if cluster::is_on() => {
            slot_commands::show_stats(word, words, protocol, held, replies)?
        }
        (b"CLUSTER", subcommand, [_, _, words @ ..]) => {
            cluster::run(subcommand, words, protocol, is_v6, held, replies)?
        }
        (b"FUNCTION", subcommand, [_, _, ..]) => {
            functions::manage(subcommand, request, protocol, replies)
        }
        (b"SCRIPT", subcommand, [_, _, words @ ..]) => scripts::manage(subcommand, words, replies)?,
        (b"CONFIG", b"SET", [_, _, pairs @ ..]) => {
            let error = operating::change_settings(pairs, held).err();
            replies.extend(error.unwrap_or("+OK\r\n".into()).into_bytes());
        }
        (b"CONFIG", b"RESETSTAT", _) => {
            counts::reset();
            cluster::reset_counts();
            replies.extend(b"+OK\r\n");
        }
        (b"CONFIG", b"REWRITE", _) => {
            let error = config_file::rewrite().err();
            replies.extend(error.unwrap_or("+OK\r\n".into()).into_bytes());
        }
        (b"CONFIG", b"INFO", [_, _, names @ ..]) => {
            settings::describe_all(names, protocol, replies)?
        }
        (b"CONFIG", _, [_, _, names @ ..]) => show_settings(names, protocol, replies)?,
        (b"MEMORY", subcommand, [_, _]) => memory_reports::run(subcommand, protocol, replies)?,
        (b"MEMORY", _, [_, _, key, options @ ..]) => memory(key, options, protocol, held, replies)?,
        (b"OBJECT", subcommand, [_, _, key]) => {
            describe_key(subcommand, key, protocol, held, replies)?
        }
        (b"PUBSUB", _, [_, _, ..]) => channels::describe(request, replies)?,
        (b"COMMAND", b"COUNT", _) => write!(replies, ":{}\r\n", NAMES.len()).ok()?,
        (b"COMMAND", b"GETKEYS", [_, _, words @ ..]) => match commands::show_keys(words) {
            Ok(keys) => bulks('*', keys.len(), keys.into_iter(), replies)?,
            Err(error) => replies.extend(error.as_bytes()),
        },
        (b"COMMAND", b"GETKEYSANDFLAGS", [_, _, words @ ..]) => {
            show_keys_and_flags(words, protocol, replies)?
        }
        (b"COMMAND", b"LIST", [_, _, filter @ ..]) => match find_names(filter) {
            Ok(names) => bulks('*', names.len(), names.into_iter(), replies)?,
            Err(error) => replies.extend(error.as_bytes()),
        },
        (b"COMMAND", b"DOCS", [_, _, names @ ..]) => documents::write(names, protocol, replies)?,
        (b"COMMAND", _, [_, _, names @ ..]) if !names.is_empty() => {
            describe_commands(names.iter(), protocol, replies)?
        }
        (b"COMMAND", ..) => describe_all(protocol, replies),
        _ => wrong_number(name, replies),
    }
    Some(())
}
