use std::borrow::Cow;

use crate::measures::SETTINGS;
use crate::server::is_wanted;
use crate::{
    Key, bulk, bulks, calls, cluster, ending, limits, log_file, lzf, order, pid_file, source,
    valkey_format, write_integer, zone,
};

const POLICIES: [&str; 8] = [
    "volatile-lru",
    "volatile-lfu",
    "volatile-random",
    "volatile-ttl",
    "allkeys-lru",
    "allkeys-lfu",
    "allkeys-random",
    "noeviction",
];
const ALIASES: &[(&str, &str)] = &[
    ("cluster-slave-no-failover", "cluster-replica-no-failover"),
    (
        "cluster-slave-validity-factor",
        "cluster-replica-validity-factor",
    ),
    ("lua-time-limit", "busy-reply-threshold"),
    ("masterauth", "primaryauth"),
    ("masteruser", "primaryuser"),
    ("min-slaves-max-lag", "min-replicas-max-lag"),
    ("min-slaves-to-write", "min-replicas-to-write"),
    ("repl-ping-slave-period", "repl-ping-replica-period"),
    ("slave-priority", "replica-priority"),
    ("slave-announce-ip", "replica-announce-ip"),
    ("slave-announce-port", "replica-announce-port"),
    ("slave-ignore-maxmemory", "replica-ignore-maxmemory"),
    ("slave-read-only", "replica-read-only"),
    ("slave-serve-stale-data", "replica-serve-stale-data"),
    ("slaveof", "replicaof"),
    (
        "slowlog-log-slower-than",
        "commandlog-execution-slower-than",
    ),
    ("slowlog-max-len", "commandlog-slow-execution-max-len"),
];
pub const CHANNELS: [&str; 2] = ["allchannels", "resetchannels"];
const OTHERS: &[(&str, &str, &[&str])] = &[
    ("acl-pubsub-default", "enum", &[]),
    ("aclfile", "string", &["immutable"]),
    ("appendonly", "bool", &["deny-loading"]),
    (zone::SETTING, "string", &[]),
    ("client-query-buffer-limit", "numeric", &["debug"]),
    (limits::OUTPUT, "special", &["multi-arg"]),
    ("bind", "special", &["multi-arg"]),
    (source::SETTING, "string", &[]),
    ("cluster-allow-pubsubshard-when-down", "bool", &[]),
    ("cluster-allow-reads-when-down", "bool", &[]),
    ("cluster-allow-replica-migration", "bool", &[]),
    ("cluster-announce-client-ipv4", "string", &[]),
    ("cluster-announce-client-ipv6", "string", &[]),
    ("cluster-announce-hostname", "string", &[]),
    ("cluster-announce-human-nodename", "string", &[]),
    ("cluster-announce-ip", "string", &[]),
    ("cluster-databases", "numeric", &["immutable"]),
    ("cluster-preferred-endpoint-type", "enum", &[]),
    ("cluster-forward-requests", "bool", &[]),
    ("cluster-replica-no-failover", "enum", &[]),
    (cluster::MEMORY_SETTING, "numeric", &[]),
    ("cluster-require-full-coverage", "bool", &[]),
    ("cluster-slot-stats-enabled", "bool", &[]),
    ("daemonize", "bool", &["immutable"]),
    ("databases", "numeric", &["immutable"]),
    ("dbfilename", "string", &["protected"]),
    ("key-load-delay", "numeric", &["hidden"]),
    ("dir", "special", &["protected", "deny-loading"]),
    ("import-mode", "bool", &["debug"]),
    (calls::TRACKING, "bool", &[]),
    (calls::PERCENTILES, "special", &["multi-arg"]),
    ("lazyfree-lazy-expire", "bool", &[]),
    ("lazyfree-lazy-server-del", "bool", &[]),
    ("lazyfree-lazy-user-del", "bool", &["debug"]),
    ("maxmemory", "numeric", &[]),
    ("maxmemory-policy", "enum", &[]),
    ("notify-keyspace-events", "special", &[]),
    ("port", "numeric", &[]),
    ("primaryauth", "string", &["sensitive"]),
    ("primaryuser", "string", &["sensitive"]),
    ("priority-subnets", "string", &[]),
    ("protected-mode", "bool", &[]),
    ("proto-max-bulk-len", "numeric", &["debug"]),
    (valkey_format::SETTING, "enum", &[]),
    (valkey_format::SUMS_SETTING, "bool", &["immutable"]),
    (lzf::SETTING, "enum", &[]),
    ("replica-announce-ip", "string", &[]),
    ("replica-announced", "bool", &[]),
    ("replica-ignore-maxmemory", "bool", &[]),
    ("replica-read-only", "bool", &["debug"]),
    ("replica-serve-stale-data", "bool", &[]),
    ("replicaof", "special", &["immutable", "multi-arg"]),
    ("requirepass", "string", &["sensitive"]),
    ("save", "special", &["multi-arg"]),
    (ending::SIGNALS[0], "enum", &["multi-arg"]),
    (ending::SIGNALS[1], "enum", &["multi-arg"]),
    ("repl-disable-tcp-nodelay", "bool", &[]),
    ("lazyfree-lazy-user-flush", "bool", &["debug"]),
    ("stop-writes-on-bgsave-error", "bool", &[]),
    ("tcp-backlog", "numeric", &["immutable"]),
    ("unixsocket", "string", &["immutable"]),
    ("unixsocketgroup", "string", &["immutable"]),
    ("unixsocketperm", "numeric", &["immutable"]),
    (pid_file::SETTING, "string", &["immutable"]),
    (log_file::LEVEL, "enum", &[]),
    (order::SETTING, "string", &[]),
    (log_file::SETTING, "string", &["immutable"]),
];

/// The newer name of a setting that has two.
pub fn find_name(name: &str) -> &str {
    let mut aliases = ALIASES.iter();
    let found = aliases.find(|(alias, _)| *alias == name);
    found.map_or(name, |(_, name)| name)
}

fn list_names() -> Vec<&'static str> {
    let measured = SETTINGS.iter().map(|setting| setting.name);
    let others = OTHERS.iter().map(|(name, ..)| *name);
    let aliases = ALIASES.iter().map(|(alias, _)| *alias);
    let mut names: Vec<_> = measured.chain(others).chain(aliases).collect();
    names.sort_unstable();
    names.dedup();
    names
}

fn find_range(name: &str) -> [String; 2] {
    let measured = SETTINGS.iter().find(|setting| setting.name == name);
    if let Some(setting) = measured {
        return setting.range().map(|limit| limit.to_string());
    }
    let mut small = [("port", u16::MAX), ("unixsocketperm", 0o777)].into_iter();
    if let Some((_, most)) = small.find(|(known, _)| *known == name) {
        return [0, most].map(|limit| limit.to_string());
    }
    let is_memory = ["maxmemory", cluster::MEMORY_SETTING].contains(&name);
    let most = [i32::MAX as u64, u64::MAX][usize::from(is_memory)];
    let least = u8::from(!is_memory);
    [least.to_string(), most.to_string()]
}

fn describe(shown: &str, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let name = find_name(shown);
    let other = OTHERS.iter().find(|(other, ..)| *other == name);
    let (kind, flags) = other.map_or(("numeric", &[][..]), |(_, kind, flags)| (*kind, *flags));
    let mut flags = flags.to_vec();
    flags.extend((shown != name).then_some("alias"));
    let mut aliases = ALIASES.iter();
    let second = aliases.find_map(|(alias, newer)| match shown {
        _ if shown == *alias => Some(*newer),
        _ if shown == *newer => Some(*alias),
        _ => None,
    });
    let choices: &[&str] = match name {
        "acl-pubsub-default" => &CHANNELS,
        "cluster-preferred-endpoint-type" => &cluster::ENDPOINTS,
        "cluster-replica-no-failover" => &cluster::FAILOVERS,
        log_file::LEVEL => log_file::LEVELS,
        valkey_format::SETTING => &valkey_format::CHECKS,
        lzf::SETTING => &lzf::CHOICES,
        "shutdown-on-sigint" | "shutdown-on-sigterm" => &ending::CHOICES,
        _ => &POLICIES,
    };
    let values: Option<(&str, Vec<Cow<str>>)> = match kind {
        "enum" => Some(("values", choices.iter().copied().map(Cow::from).collect())),
        "numeric" => Some(("range", find_range(name).map(Cow::from).into())),
        _ => None,
    };
    let count = 3 + usize::from(second.is_some()) + usize::from(values.is_some());
    let (start, length) = [(b'*', count * 2), (b'%', count)][usize::from(protocol == 3)];
    write_integer(start, length as i64, replies);
    for text in ["name", shown, "type", kind, "flags"] {
        bulk(text.as_bytes(), replies)?;
    }
    bulks('*', flags.len(), flags.iter(), replies)?;
    for text in second.iter().flat_map(|second| ["alias", second]) {
        bulk(text.as_bytes(), replies)?;
    }
    if let Some((name, values)) = values {
        bulk(name.as_bytes(), replies)?;
        let texts = values.iter().map(|value| value.as_bytes());
        bulks('*', values.len(), texts, replies)?;
    }
    Some(())
}

pub fn describe_all(patterns: &[Key], protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let mut names = list_names();
    names.retain(|name| is_wanted(patterns, name));
    write_integer(b'*', names.len() as i64, replies);
    names
        .iter()
        .try_for_each(|name| describe(name, protocol, replies))
}
