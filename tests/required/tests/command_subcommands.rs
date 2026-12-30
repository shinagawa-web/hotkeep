use support::{Connection, OwnServer, request, start_server};

const SUBCOMMANDS: &str = "\
    acl|whoami 2;noscript loading stale;slow;;\n\
    client|getname 2;noscript loading stale allow_busy;slow connection;;\n\
    client|id 2;noscript loading stale allow_busy;slow connection;;\n\
    client|info 2;noscript loading stale;slow connection;nondeterministic_output;\n\
    client|kill -3;admin noscript loading stale;admin slow dangerous connection;;\n\
    client|list -2;admin noscript loading stale;admin slow dangerous \
        connection;nondeterministic_output;\n\
    client|no-evict 3;admin noscript loading stale allow_busy;admin slow dangerous connection;;\n\
    client|no-touch 3;noscript loading stale allow_busy;slow connection;;\n\
    client|setinfo 4;noscript loading stale allow_busy;slow connection;request_policy:all_nodes \
        response_policy:all_succeeded;\n\
    client|setname 3;noscript loading stale allow_busy;slow connection;request_policy:all_nodes \
        response_policy:all_succeeded;\n\
    client|tracking -3;noscript loading stale;slow connection;;\n\
    client|unpause 2;admin noscript loading stale;admin slow dangerous connection;;\n\
    cluster|addslots -3;admin stale no_async_loading;admin slow dangerous;;\n\
    cluster|addslotsrange -4;admin stale no_async_loading;admin slow dangerous;;\n\
    cluster|bumpepoch 2;admin stale no_async_loading;admin slow \
        dangerous;nondeterministic_output;\n\
    cluster|cancelslotmigrations 2;admin stale no_async_loading;admin slow dangerous;;\n\
    cluster|count-failure-reports 3;admin stale;admin slow dangerous;nondeterministic_output;\n\
    cluster|countkeysinslot 3;stale;slow;;\n\
    cluster|delslots -3;admin stale no_async_loading;admin slow dangerous;;\n\
    cluster|delslotsrange -4;admin stale no_async_loading;admin slow dangerous;;\n\
    cluster|failover -2;admin stale no_async_loading;admin slow dangerous;;\n\
    cluster|flushslot -3;write admin no_async_loading;keyspace write admin slow dangerous;;\n\
    cluster|flushslots 2;admin stale no_async_loading;admin slow dangerous;;\n\
    cluster|forget 3;admin stale no_async_loading;admin slow dangerous;;\n\
    cluster|getkeysinslot 4;stale;slow;nondeterministic_output;\n\
    cluster|getslotmigrations 2;admin stale no_async_loading;admin slow dangerous;;\n\
    cluster|help 2;loading stale;slow;;\n\
    cluster|info 2;loading stale;slow;nondeterministic_output;\n\
    cluster|keyslot 3;stale;slow;;\n\
    cluster|links 2;stale;slow;nondeterministic_output;\n\
    cluster|meet -4;admin stale no_async_loading;admin slow dangerous;;\n\
    cluster|migrateslots -4;admin stale no_async_loading;admin slow dangerous;;\n\
    cluster|myid 2;loading stale;slow;;\n\
    cluster|myshardid 2;loading stale;slow;nondeterministic_output;\n\
    cluster|nodes 2;loading stale;slow;nondeterministic_output;\n\
    cluster|replicas 3;admin stale;admin slow dangerous;nondeterministic_output;\n\
    cluster|replicate -3;admin noscript stale no_async_loading;admin slow dangerous;;\n\
    cluster|reset -2;admin noscript stale;admin slow dangerous;;\n\
    cluster|saveconfig 2;admin stale no_async_loading;admin slow dangerous;;\n\
    cluster|set-config-epoch 3;admin stale no_async_loading;admin slow dangerous;;\n\
    cluster|setslot -4;admin stale no_async_loading;admin slow dangerous;;\n\
    cluster|shards 2;loading stale;slow;nondeterministic_output;\n\
    cluster|slaves 3;admin stale;admin slow dangerous;nondeterministic_output;\n\
    cluster|slot-stats -4;loading stale;slow;nondeterministic_output request_policy:all_shards;\n\
    cluster|slots 2;loading stale;slow;nondeterministic_output;\n\
    cluster|syncslots -3;admin stale no_async_loading;admin slow dangerous;;\n\
    commandlog|get 4;admin loading stale;admin slow dangerous;request_policy:all_nodes \
        nondeterministic_output;\n\
    commandlog|len 3;admin loading stale;admin slow dangerous;request_policy:all_nodes \
        response_policy:agg_sum nondeterministic_output;\n\
    commandlog|reset 3;admin loading stale;admin slow dangerous;request_policy:all_nodes \
        response_policy:all_succeeded;\n\
    command|count 2;loading stale;slow connection;;\n\
    command|getkeys -3;loading stale;slow connection;;\n\
    command|info -2;loading stale;slow connection;nondeterministic_output_order;\n\
    config|get -3;admin noscript loading stale;admin slow dangerous;;\n\
    config|resetstat 2;admin noscript loading stale;admin slow dangerous;request_policy:all_nodes \
        response_policy:all_succeeded;\n\
    config|set -4;admin noscript loading stale;admin slow dangerous;request_policy:all_nodes \
        response_policy:all_succeeded;\n\
    function|delete 3;write noscript;write slow scripting;request_policy:all_shards \
        response_policy:all_succeeded;\n\
    function|dump 2;noscript;slow scripting;;\n\
    function|flush -2;write noscript;write slow scripting;request_policy:all_shards \
        response_policy:all_succeeded;\n\
    function|kill 2;noscript allow_busy;slow scripting;request_policy:all_shards \
        response_policy:one_succeeded;\n\
    function|list -2;noscript;slow scripting;nondeterministic_output_order;\n\
    function|load -3;write denyoom noscript;write slow scripting;request_policy:all_shards \
        response_policy:all_succeeded;\n\
    function|restore -3;write denyoom noscript;write slow scripting;request_policy:all_shards \
        response_policy:all_succeeded;\n\
    function|stats 2;noscript allow_busy;slow scripting;nondeterministic_output \
        request_policy:all_shards response_policy:special;\n\
    hotkeys|get 2;admin loading stale;admin slow dangerous;;\n\
    hotkeys|help 2;loading stale;slow;;\n\
    hotkeys|reset 2;admin loading stale;admin slow dangerous;;\n\
    latency|doctor 2;admin noscript loading stale;admin slow dangerous;nondeterministic_output \
        request_policy:all_nodes response_policy:special;\n\
    latency|histogram -2;admin noscript loading stale;admin slow \
        dangerous;nondeterministic_output request_policy:all_nodes response_policy:special;\n\
    latency|history 3;admin noscript loading stale;admin slow dangerous;nondeterministic_output \
        request_policy:all_nodes response_policy:special;\n\
    latency|latest 2;admin noscript loading stale;admin slow dangerous;nondeterministic_output \
        request_policy:all_nodes response_policy:special;\n\
    latency|reset -2;admin noscript loading stale;admin slow dangerous;request_policy:all_nodes \
        response_policy:agg_sum;\n\
    memory|usage -3;readonly;read slow;;RO\n\
    module|list 2;admin noscript;admin slow dangerous;nondeterministic_output_order;\n\
    object|encoding 3;readonly;keyspace read slow;nondeterministic_output;RO\n\
    object|freq 3;readonly;keyspace read slow;nondeterministic_output;RO\n\
    object|help 2;loading stale;keyspace slow;;\n\
    object|idletime 3;readonly;keyspace read slow;nondeterministic_output;RO\n\
    object|refcount 3;readonly;keyspace read slow;nondeterministic_output;RO\n\
    pubsub|channels -2;pubsub loading stale;pubsub slow;;\n\
    pubsub|numpat 2;pubsub loading stale;pubsub slow;;\n\
    pubsub|numsub -2;pubsub loading stale;pubsub slow;;\n\
    pubsub|shardchannels -2;pubsub loading stale;pubsub slow;;\n\
    pubsub|shardnumsub -2;pubsub loading stale;pubsub slow;;\n\
    script|exists -3;noscript stale;slow scripting;request_policy:all_shards \
        response_policy:agg_logical_and;\n\
    script|flush -2;noscript stale;slow scripting;request_policy:all_nodes \
        response_policy:all_succeeded;\n\
    script|kill 2;noscript allow_busy;slow scripting;request_policy:all_shards \
        response_policy:one_succeeded;\n\
    script|load 3;denyoom noscript stale;slow scripting;request_policy:all_nodes \
        response_policy:all_succeeded;\n\
    script|show 3;noscript stale;slow scripting;;\n\
    slowlog|get -2;admin loading stale;admin slow dangerous;request_policy:all_nodes \
        nondeterministic_output;\n\
    slowlog|len 2;admin loading stale;admin slow dangerous;request_policy:all_nodes \
        response_policy:agg_sum nondeterministic_output;\n\
    slowlog|reset 2;admin loading stale;admin slow dangerous;request_policy:all_nodes \
        response_policy:all_succeeded;\n\
    xgroup|create -5;write denyoom;write stream slow;;RW insert\n\
    xgroup|createconsumer 5;write denyoom;write stream slow;;RW insert\n\
    xgroup|delconsumer 5;write;write stream slow;;RW delete\n\
    xgroup|destroy 4;write;write stream slow;;RW delete\n\
    xgroup|help 2;loading stale;stream slow;;\n\
    xgroup|setid -5;write;write stream slow;;RW update\n\
    xinfo|consumers 4;readonly;read stream slow;nondeterministic_output;RO access\n\
    xinfo|groups 3;readonly;read stream slow;;RO access\n\
    xinfo|help 2;loading stale;stream slow;;\n\
    xinfo|stream -3;readonly;read stream slow;;RO access";

fn hello(protocol: usize) -> (OwnServer, Connection) {
    let server = start_server();
    let mut connection = server.connect("");
    ask(&mut connection, &format!("HELLO {protocol}"));
    (server, connection)
}

fn read_reply(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let mut reply = String::from_utf8(line).unwrap();
    let count = reply[1..].trim_end().parse().unwrap_or(0);
    let count = match &reply[..1] {
        "$" if count > 0 => {
            let text = connection.receive_exactly(count + 2);
            reply += &String::from_utf8(text).unwrap();
            0
        }
        "*" | "~" => count,
        "%" => 2 * count,
        _ => 0,
    };
    for _ in 0..count {
        reply += &read_reply(connection);
    }
    reply
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    read_reply(connection)
}

fn bulk(text: &str) -> String {
    format!("${}\r\n{text}\r\n", text.len())
}

fn list(kind: char, words: &str, write: impl Fn(&str) -> String) -> String {
    let words: Vec<_> = words.split_whitespace().map(write).collect();
    format!("{kind}{}\r\n{}", words.len(), words.concat())
}

fn key_places(flags: &str, protocol: usize) -> String {
    let (set, map, half) = [('*', '*', 1), ('~', '%', 2)][protocol - 2];
    let map = |count: usize| format!("{map}{}\r\n", count / half);
    let part = |name: &str, kind: &str, values: &[(&str, usize)]| {
        let values = values
            .iter()
            .map(|(name, value)| format!("{}:{value}\r\n", bulk(name)));
        let values: Vec<_> = values.collect();
        let start = [bulk(name), map(4), bulk("type"), bulk(kind), bulk("spec")].concat();
        start + &map(2 * values.len()) + &values.concat()
    };
    [
        map(6),
        bulk("flags"),
        list(set, flags, |flag| format!("+{flag}\r\n")),
        part("begin_search", "index", &[("index", 2)]),
        part(
            "find_keys",
            "range",
            &[("lastkey", 0), ("keystep", 1), ("limit", 0)],
        ),
    ]
    .concat()
}

fn entry(line: &str, protocol: usize) -> String {
    let set = ['*', '~'][protocol - 2];
    let parts: Vec<_> = line.split(';').collect();
    let [name, flags, categories, tips, keys] = parts[..] else {
        panic!("{line} does not have five parts");
    };
    let (name, length) = name.split_once(' ').unwrap();
    let (numbers, places) = match keys {
        "" => ([0; 3], format!("{set}0\r\n")),
        _ => (
            [2, 2, 1],
            format!("{set}1\r\n{}", key_places(keys, protocol)),
        ),
    };
    [
        format!("*10\r\n{}:{length}\r\n", bulk(name)),
        list(set, flags, |flag| format!("+{flag}\r\n")),
        numbers.map(|number| format!(":{number}\r\n")).concat(),
        list(set, categories, |category| format!("+@{category}\r\n")),
        list(set, tips, bulk),
        places,
        "*0\r\n".into(),
    ]
    .concat()
}

fn lines_of(command: &str) -> impl Iterator<Item = &'static str> {
    let start = format!("{command}|");
    SUBCOMMANDS
        .lines()
        .filter(move |line| line.starts_with(&start))
}

fn container(command: &str, protocol: usize) -> String {
    let empty = ["*0\r\n", "~0\r\n"][protocol - 2];
    let set = ['*', '~'][protocol - 2];
    let entries: Vec<_> = lines_of(command)
        .map(|line| entry(line, protocol))
        .collect();
    let zeros = ":0\r\n".repeat(3);
    let start = format!("*10\r\n{}:-2\r\n{empty}{zeros}", bulk(command));
    let end = format!("{set}1\r\n+@slow\r\n{empty}{empty}*{}\r\n", entries.len());
    start + &end + &entries.concat()
}

fn check_subcommands(commands: &[&str]) {
    for protocol in [2, 3] {
        let (_server, mut connection) = hello(protocol);
        for command in commands {
            for line in lines_of(command) {
                let name = line.split(' ').next().unwrap();
                let expected = format!("*1\r\n{}", entry(line, protocol));
                assert_eq!(
                    ask(&mut connection, &format!("COMMAND INFO {name}")),
                    expected
                );
            }
        }
    }
}

fn check_holds(reply: &str, commands: &[&str], protocol: usize) {
    for line in commands.iter().flat_map(|command| lines_of(command)) {
        let count = reply.matches(&entry(line, protocol)).count();
        assert_eq!(count, 1, "{line} in RESP{protocol}");
    }
}

#[test]
fn subcommands_of_acl_client_and_command() {
    check_subcommands(&["acl", "client", "command"]);
}

#[test]
fn subcommands_of_cluster() {
    check_subcommands(&["cluster"]);
}

#[test]
fn subcommands_of_config_memory_module_and_pubsub() {
    check_subcommands(&["config", "memory", "module", "pubsub"]);
}

#[test]
fn subcommands_of_function_and_script() {
    check_subcommands(&["function", "script"]);
}

#[test]
fn subcommands_of_logs_latency_and_hotkeys() {
    check_subcommands(&["commandlog", "slowlog", "latency", "hotkeys"]);
}

#[test]
fn subcommands_of_object_and_streams() {
    check_subcommands(&["object", "xgroup", "xinfo"]);
}

#[test]
fn whole_entries_with_subcommands() {
    for protocol in [2, 3] {
        let (_server, mut connection) = hello(protocol);
        for command in ["hotkeys", "object", "xgroup", "xinfo"] {
            assert_eq!(
                ask(&mut connection, &format!("COMMAND INFO {command}")),
                format!("*1\r\n{}", container(command, protocol))
            );
        }
    }
}

#[test]
fn entry_of_cluster_holds_its_subcommands() {
    for protocol in [2, 3] {
        let (_server, mut connection) = hello(protocol);
        let reply = ask(&mut connection, "COMMAND INFO CLUSTER");
        check_holds(&reply, &["cluster"], protocol);
        let expected = format!("*1\r\n{}", container("cluster", protocol));
        assert_eq!(reply.len(), expected.len());
        let start = expected.split("cluster|").next().unwrap();
        assert!(reply.starts_with(&start[..start.len() - "*10\r\n$00\r\n".len()]));
    }
}

#[test]
fn command_holds_all_subcommands() {
    let mut commands: Vec<_> = SUBCOMMANDS
        .lines()
        .map(|line| line.split('|').next().unwrap())
        .collect();
    commands.dedup();
    for protocol in [2, 3] {
        let (_server, mut connection) = hello(protocol);
        let reply = ask(&mut connection, "COMMAND");
        check_holds(&reply, &commands, protocol);
        let count = ask(&mut connection, "COMMAND COUNT");
        assert_eq!(reply.lines().next().unwrap()[1..], count.trim_end()[1..]);
    }
}

#[test]
fn listed_subcommands_are_known() {
    let (_server, mut connection) = hello(2);
    let reply = ask(&mut connection, "COMMAND");
    let names = reply.lines().filter_map(|line| line.split_once('|'));
    let names: Vec<_> = names.collect();
    assert!(names.contains(&("config", "set")));
    ask(&mut connection, "MULTI");
    for (command, subcommand) in names {
        let reply = ask(&mut connection, &format!("{command} {subcommand}"));
        assert!(
            !reply.contains("unknown"),
            "{command} {subcommand}: {reply}"
        );
    }
}

#[test]
fn info_of_known_and_unknown_subcommands() {
    for (protocol, missing) in [(2, "$-1\r\n"), (3, "_\r\n")] {
        let (_server, mut connection) = hello(protocol);
        let line = "COMMAND INFO config|nope CONFIG|Set get|x config|set|x config| |set config|set";
        let set = lines_of("config").find(|line| line.starts_with("config|set "));
        let set = entry(set.unwrap(), protocol);
        assert_eq!(
            ask(&mut connection, line),
            format!("*7\r\n{missing}{set}{}{set}", missing.repeat(4))
        );
    }
}
