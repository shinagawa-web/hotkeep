use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OwnServer, array, free_port, launch_server, request, run, start_server,
    start_server_with,
};

const OF_VALKEY: &str = r#"
bind 127.0.0.1 -::1
protected-mode yes
port 6379
tcp-backlog 511
timeout 0
tcp-keepalive 300
daemonize no
pidfile /var/run/valkey_6379.pid
loglevel notice
logfile ""
databases 16
always-show-logo no
hide-user-data-from-log yes
set-proc-title yes
proc-title-template "{title} {listen-addr} {server-mode}"
locale-collate ""
stop-writes-on-bgsave-error yes
rdbcompression yes
rdbchecksum yes
rdb-version-check strict
dbfilename dump.rdb
rdb-del-sync-files no
dir ./
replica-serve-stale-data yes
replica-read-only yes
repl-diskless-sync yes
repl-diskless-sync-delay 5
repl-diskless-sync-max-replicas 0
repl-diskless-load disabled
repl-compression no
dual-channel-replication-enabled no
repl-disable-tcp-nodelay no
repl-throttling-enabled no
replica-priority 100
acllog-max-len 128
lazyfree-lazy-eviction yes
lazyfree-lazy-expire yes
lazyfree-lazy-server-del yes
replica-lazy-flush yes
lazyfree-lazy-user-del yes
lazyfree-lazy-user-flush yes
oom-score-adj no
oom-score-adj-values 0 200 800
disable-thp yes
appendonly no
appendfilename "appendonly.aof"
appenddirname "appendonlydir"
appendfsync everysec
no-appendfsync-on-rewrite no
auto-aof-rewrite-percentage 100
auto-aof-rewrite-min-size 64mb
aof-load-truncated yes
aof-use-rdb-preamble yes
aof-timestamp-enabled no
commandlog-execution-slower-than 10000
commandlog-slow-execution-max-len 128
commandlog-request-larger-than 1048576
commandlog-large-request-max-len 128
commandlog-reply-larger-than 1048576
commandlog-large-reply-max-len 128
latency-monitor-threshold 0
notify-keyspace-events ""
hash-max-listpack-entries 512
hash-max-listpack-value 64
list-max-listpack-size -2
list-compress-depth 0
set-max-intset-entries 512
set-max-listpack-entries 128
set-max-listpack-value 64
zset-max-listpack-entries 128
zset-max-listpack-value 64
hll-sparse-max-bytes 3000
stream-node-max-bytes 4096
stream-node-max-entries 100
activerehashing yes
client-output-buffer-limit normal 0 0 0
client-output-buffer-limit replica 256mb 64mb 60
client-output-buffer-limit pubsub 32mb 8mb 60
hz 10
aof-rewrite-incremental-fsync yes
rdb-save-incremental-fsync yes
jemalloc-bg-thread yes
"#;
const USED: &str = "\
    acl-pubsub-default aclfile acllog-max-len availability-zone bind busy-reply-threshold \
    client-output-buffer-limit client-query-buffer-limit cluster-allow-replica-migration \
    cluster-announce-bus-port cluster-announce-hostname cluster-announce-human-nodename \
    cluster-announce-ip cluster-announce-port cluster-config-file cluster-enabled \
    cluster-node-timeout cluster-port cluster-preferred-endpoint-type cluster-replica-no-failover \
    cluster-require-full-coverage cluster-slave-no-failover cluster-slot-migration-log-max-len \
    cluster-slot-stats-enabled commandlog-execution-slower-than commandlog-large-reply-max-len \
    commandlog-large-request-max-len commandlog-reply-larger-than commandlog-request-larger-than \
    commandlog-slow-execution-max-len dbfilename dir enable-debug-command \
    hotkeys-sampling-percentage hotkeys-top-k import-mode latency-monitor-threshold \
    latency-tracking latency-tracking-info-percentiles lazyfree-lazy-expire \
    lazyfree-lazy-server-del lfu-decay-time lfu-log-factor lua-time-limit masterauth masteruser \
    maxclients maxclients-reserved maxmemory maxmemory-clients maxmemory-policy maxmemory-samples \
    min-replicas-max-lag min-replicas-to-write min-slaves-max-lag min-slaves-to-write \
    notify-keyspace-events port primaryauth primaryuser priority-subnets protected-mode \
    rdb-version-check repl-backlog-size repl-backlog-ttl repl-ping-replica-period \
    repl-ping-slave-period replica-priority replica-serve-stale-data replicaof requirepass save \
    shutdown-timeout slave-priority slave-serve-stale-data slaveof slowlog-log-slower-than \
    slowlog-max-len stop-writes-on-bgsave-error stream-node-max-entries tcp-keepalive timeout \
    tracking-table-max-keys";
const UNUSED: &str = "\
    active-defrag-cycle-max active-defrag-cycle-min active-defrag-cycle-us \
    active-defrag-ignore-bytes active-defrag-max-scan-fields active-defrag-threshold-lower \
    active-defrag-threshold-upper active-expire-effort activedefrag activerehashing \
    always-show-logo aof-load-truncated aof-rewrite-cpulist aof-rewrite-incremental-fsync \
    aof-timestamp-enabled aof-use-rdb-preamble aof_rewrite_cpulist appenddirname appendfilename \
    appendfsync auto-aof-rewrite-min-size auto-aof-rewrite-percentage bgsave-cpulist \
    bgsave_cpulist bio-cpulist bio_cpulist cluster-allow-pubsubshard-when-down \
    cluster-announce-client-tls-port cluster-announce-tls-port cluster-blacklist-ttl \
    cluster-config-save-behavior cluster-link-sendbuf-limit cluster-manual-failover-timeout \
    cluster-migration-barrier cluster-replica-priority cluster-replica-validity-factor \
    cluster-slave-validity-factor crash-log-enabled crash-memcheck-enabled disable-thp \
    dual-channel-replication-enabled forkless-infrastructure-enabled forkless-policy \
    hash-max-listpack-entries hash-max-listpack-value hash-max-ziplist-entries \
    hash-max-ziplist-value hash-seed hide-user-data-from-log hll-sparse-max-bytes \
    hotkeys-window-seconds hz ignore-warnings io-threads jemalloc-bg-thread lazyfree-lazy-eviction \
    lazyfree-lazy-user-del lazyfree-lazy-user-flush list-compress-depth list-max-listpack-size \
    list-max-ziplist-size log-format log-timestamp-format logfile loglevel \
    max-new-connections-per-cycle max-new-tls-connections-per-cycle maxmemory-eviction-tenacity \
    maxmemory-scripts mptcp no-appendfsync-on-rewrite oom-score-adj oom-score-adj-values pidfile \
    prefetch-batch-max-size priority-preemptive-poll-interval-us proc-title-template \
    propagation-error-behavior rdb-del-sync-files rdb-save-incremental-fsync rdbchecksum \
    rdbcompression rdma-bind rdma-completion-vector rdma-rx-size repl-compression \
    repl-disable-tcp-nodelay repl-diskless-load repl-diskless-sync repl-diskless-sync-delay \
    repl-diskless-sync-max-replicas repl-mptcp repl-throttling-enabled repl-timeout \
    replica-ignore-disk-write-errors replica-ignore-maxmemory replica-lazy-flush server-cpulist \
    server_cpulist set-max-intset-entries set-max-listpack-entries set-max-listpack-value \
    set-proc-title slave-ignore-maxmemory slave-lazy-flush slot-migration-max-failover-repl-bytes \
    stream-node-max-bytes syslog-enabled syslog-facility syslog-ident tcp-backlog \
    tls-alt-cert-file tls-alt-key-file tls-alt-key-file-pass tls-auth-clients \
    tls-auth-clients-user tls-auto-reload-interval tls-ca-cert-dir tls-ca-cert-file tls-cert-file \
    tls-ciphers tls-ciphersuites tls-client-cert-file tls-client-key-file tls-client-key-file-pass \
    tls-dh-params-file tls-groups tls-key-file tls-key-file-pass tls-prefer-server-ciphers \
    tls-protocols tls-session-cache-size tls-session-cache-timeout tls-session-caching \
    unixsocketgroup unixsocketperm zset-max-listpack-entries zset-max-listpack-value \
    zset-max-ziplist-entries zset-max-ziplist-value";
const OLD: &str = "\
    dynamic-hz io-threads-do-reads list-max-ziplist-entries list-max-ziplist-value \
    lua-replicate-commands";
const ONLY: &[(&str, &str, &str)] = &[
    ("bind-source-addr", "", "x"),
    ("cluster-allow-reads-when-down", "no", "yes"),
    ("cluster-announce-client-ipv4", "", "x"),
    ("cluster-announce-client-ipv6", "", "x"),
    ("cluster-announce-client-port", "0", "7"),
    ("enable-module-command", "no", "yes"),
    ("enable-protected-configs", "no", "yes"),
    ("extended-redis-compatibility", "no", "yes"),
    ("locale-collate", "", "x"),
    ("proto-max-bulk-len", "512mb", "1gb"),
    ("rdma-port", "0", "7"),
    ("replica-announce-ip", "", "x"),
    ("replica-announce-port", "0", "7"),
    ("replica-announced", "yes", "no"),
    ("replica-read-only", "yes", "no"),
    ("shutdown-on-sigint", "default", "nosave"),
    ("shutdown-on-sigterm", "default", "nosave"),
    ("slave-announce-ip", "", "x"),
    ("slave-announce-port", "0", "7"),
    ("slave-read-only", "yes", "no"),
    ("socket-mark-id", "0", "7"),
    ("supervised", "no", "yes"),
    ("tls-cluster", "no", "yes"),
    ("tls-port", "0", "7"),
    ("tls-replication", "no", "yes"),
    ("unixsocket", "", "x"),
    ("appendonly", "no", "yes"),
    ("cluster-databases", "1", "2"),
    ("daemonize", "no", "yes"),
    ("databases", "16", "32"),
];

struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        let port = free_port().unwrap();
        let path = std::env::temp_dir().join(format!("hotkeep-file-of-valkey-{port}"));
        fs::create_dir(&path).unwrap();
        Folder(path)
    }

    fn write(&self, name: &str, text: &str) -> String {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path.to_str().unwrap().into()
    }

    fn start(&self, text: &str, arguments: &[&str]) -> OwnServer {
        let file = self.write("main.conf", text);
        start_server_with(&[&[&*file], arguments].concat(), &[])
    }

    fn reason(&self, text: &str, arguments: &[&str]) -> String {
        let file = self.write("main.conf", text);
        ends(&[&[&*file], arguments].concat())
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn ends(arguments: &[&str]) -> String {
    let server = launch_server(free_port().unwrap(), arguments, &[]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Some(status) = server.ended() {
            assert!(!status.success(), "{arguments:?}");
            return server.log();
        }
        sleep(Duration::from_millis(10));
    }
    panic!("the server runs with {arguments:?}");
}

fn expect(server: &OwnServer, name: &str, value: &str) {
    let wanted = array(&[name, value]);
    run(
        &mut server.connect(name),
        &format!("CONFIG GET {name}"),
        &wanted,
    );
}

fn read_bulk(connection: &mut Connection) -> String {
    let length = read_line(connection);
    let length: usize = length.strip_prefix('$').unwrap().parse().unwrap();
    let mut text = connection.receive_exactly(length + 2);
    text.truncate(length);
    String::from_utf8(text).unwrap()
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = String::new();
    while !line.ends_with("\r\n") {
        line.push(connection.receive_exactly(1)[0].into());
    }
    line.trim_end().into()
}

fn is_valkey() -> bool {
    let server = start_server();
    let mut connection = server.connect("kind: ");
    connection.send(&request(&[b"INFO", b"server"]));
    read_bulk(&mut connection).contains("server_name:valkey")
}

fn lines_about_unused(server: &OwnServer) -> Vec<String> {
    let log = server.log();
    let lines = log.lines();
    let lines = lines.filter_map(|line| line.strip_prefix("hotkeep does not use the setting "));
    let is_unused = |line: &&str| {
        let name = line.split(' ').next();
        names(UNUSED).chain(names(OLD)).any(|one| Some(one) == name)
    };
    lines.filter(is_unused).map(String::from).collect()
}

fn names(text: &str) -> impl Iterator<Item = &str> {
    text.split_whitespace()
}

#[test]
fn the_file_of_valkey() {
    let folder = Folder::new();
    let text = OF_VALKEY.replace("/var/run/valkey_6379.pid", "valkey.pid");
    let server = folder.start(&text, &[]);
    expect(&server, "port", &server.port().to_string());
    expect(&server, "lazyfree-lazy-expire", "yes");
    expect(&server, "acllog-max-len", "128");
    if is_valkey() {
        return;
    }
    expect(&server, "bind", "127.0.0.1 -::1");
    let told = lines_about_unused(&server);
    let of_file = OF_VALKEY.lines().filter_map(|line| line.split(' ').next());
    let wanted: BTreeSet<_> = of_file
        .filter(|name| names(UNUSED).any(|one| one == *name))
        .collect();
    let found: BTreeSet<_> = told
        .iter()
        .filter_map(|line| line.split(' ').next())
        .collect();
    assert_eq!(found, wanted);
    assert_eq!(told.len(), wanted.len(), "{told:?}");
    let place = format!("tcp-backlog in line 5 of {}/main.conf", folder.0.display());
    assert!(told.contains(&place), "{told:?}");
}

#[test]
fn every_setting_has_a_kind() {
    let only = ONLY.iter().map(|(name, ..)| *name);
    let mut known: Vec<_> = names(USED).chain(names(UNUSED)).chain(only).collect();
    known.sort();
    if is_valkey() {
        let server = start_server();
        let mut connection = server.connect("all: ");
        connection.send(&request(&[b"CONFIG", b"GET", b"*"]));
        let count: usize = read_line(&mut connection)[1..].parse().unwrap();
        let texts: Vec<_> = (0..count).map(|_| read_bulk(&mut connection)).collect();
        let mut found: Vec<_> = texts.chunks(2).map(|pair| &*pair[0]).collect();
        found.sort();
        assert_eq!(found, known);
        return;
    }
    let folder = Folder::new();
    let all = names(UNUSED).chain(names(OLD));
    let (older, newer): (Vec<_>, Vec<_>) = all.partition(|name| name.contains("slave"));
    for all in [older, newer] {
        let text: String = all.iter().map(|name| format!("{name} 1 2\n")).collect();
        let server = folder.start(&text, &["--hz", "20"]);
        let told = lines_about_unused(&server);
        let found: BTreeSet<_> = told
            .iter()
            .filter_map(|line| line.split(' ').next())
            .collect();
        let wanted: BTreeSet<_> = all.iter().copied().chain(["hz"]).collect();
        assert_eq!(found, wanted);
        assert_eq!(told.len(), wanted.len());
        assert!(told.contains(&"hz in the arguments".into()), "{told:?}");
    }
}

#[test]
fn settings_with_one_value() {
    let folder = Folder::new();
    let good: String = ONLY
        .iter()
        .map(|(name, good, _)| format!("{name} \"{good}\"\n"))
        .collect();
    let server = folder.start(&good, &[]);
    expect(&server, "appendonly", "no");
    if is_valkey() {
        return;
    }
    assert_eq!(server.log(), "");
    folder.start("supervised AUTO\nproto-max-bulk-len 536870912\n", &[]);
    for (name, good, wrong) in ONLY {
        let reason = folder.reason(&format!("# first\n{name} {wrong}\n"), &[]);
        let wanted = format!("main.conf: hotkeep starts only with {name} \\\"{good}\\\"");
        let plain = reason.replace("\\\\\\\"", "\\\"");
        assert!(plain.contains(&wanted), "{reason}");
        assert!(reason.contains("wrong setting in line 2 of "), "{reason}");
    }
    let reason = ends(&["--appendonly", "yes"]);
    assert!(
        reason.contains("wrong setting in the arguments: "),
        "{reason}"
    );
    assert!(reason.contains("usage: hotkeep"), "{reason}");
}

#[test]
fn what_nobody_knows() {
    let folder = Folder::new();
    let is_valkey = is_valkey();
    for (text, reason) in [
        (
            "no-such-setting yes",
            "hotkeep has no setting no-such-setting",
        ),
        (
            "loadmodule /nowhere.so",
            "hotkeep has no setting loadmodule",
        ),
        (
            "sentinel monitor one 127.0.0.1 1 1",
            "hotkeep has no setting sentinel",
        ),
        ("hz", "hz needs a value"),
        ("maxmemory", "wrong value for maxmemory"),
        ("maxmemory 1mb 2mb", "wrong value for maxmemory"),
        ("cluster-enabled perhaps", "wrong value for cluster-enabled"),
        ("include", "include needs one file at line 1 of "),
        ("tls-port", "hotkeep starts only with tls-port"),
    ] {
        let log = folder.reason(&format!("{text}\n"), &[]);
        assert!(is_valkey || log.contains(reason), "{log}");
    }
    let log = ends(&["--no-such-setting", "yes"]);
    assert!(
        is_valkey || log.contains("hotkeep has no setting no-such-setting"),
        "{log}"
    );
}

#[test]
fn the_later_one_counts() {
    let folder = Folder::new();
    let text = "maxmemory 1mb\nappendonly yes\ntls-port 1\nslave-priority 1\nappendfsync no\n\
        slowlog-max-len 5\ndir /nowhere-at-all\nMAXMEMORY 5mb\nappendonly no\ntls-port 0\n\
        replica-priority 100\nappendfsync always\ncommandlog-slow-execution-max-len 7\ndir .\n\
        acllog-max-len 3\n";
    let text = match is_valkey() {
        true => text
            .replace("dir /nowhere-at-all\n", "")
            .replace("tls-port 1\n", ""),
        false => text.into(),
    };
    let server = folder.start(&text, &["--acllog-max-len", "4"]);
    expect(&server, "maxmemory", "5242880");
    expect(&server, "appendonly", "no");
    expect(&server, "slowlog-max-len", "7");
    expect(&server, "acllog-max-len", "4");
    let server = folder.start("replicaof 127.0.0.1 1\nslaveof NO ONE\n", &[]);
    expect(&server, "replicaof", "");
}

#[test]
fn other_files() {
    let folder = Folder::new();
    let one = folder.write("parts/one.conf", "maxmemory 1mb\nacllog-max-len 1\n");
    folder.write("parts/two.conf", "maxmemory 2mb\n");
    folder.write("parts/.hidden.conf", "maxmemory 3mb\n");
    let all = folder.0.display();
    for (text, memory) in [
        (format!("include {one}\n"), "1048576"),
        (format!("maxmemory 9mb\ninclude {one}\n"), "1048576"),
        (format!("include {one}\nmaxmemory 9mb\n"), "9437184"),
        (format!("include {all}/parts/*.conf\n"), "2097152"),
        (format!("INCLUDE \"{all}/p?rts/[no]*.conf\"\n"), "1048576"),
        (format!("include {all}/*/[!t]*.conf\n"), "1048576"),
        (format!("include {all}/*/one.conf\n"), "1048576"),
        (format!("include {all}/*/none.conf\n"), "0"),
        (format!("include {all}/parts/.h*.conf\n"), "3145728"),
        (
            format!("maxmemory 4mb\ninclude {all}/nothing/*.conf\n"),
            "4194304",
        ),
    ] {
        let server = folder.start(&text, &[]);
        expect(&server, "maxmemory", memory);
    }
    let server = folder.start(
        "maxmemory 9mb\n",
        &["--include", &one, "--acllog-max-len", "2"],
    );
    expect(&server, "maxmemory", "1048576");
    expect(&server, "acllog-max-len", "2");
    folder.reason(&format!("include {all}/none.conf\n"), &[]);
    folder.reason(&format!("include {one} {one}\n"), &[]);
    if !is_valkey() {
        let log = folder.reason(&format!("include {all}/main.conf\n"), &[]);
        assert!(log.contains("too many files at line 1 of "), "{log}");
    }
}
