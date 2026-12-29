use support::{Connection, array, exchange, on_connection, request, run, set};

const EMPTY: &[u8] = b"*0\r\n";

fn read_value(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let line = String::from_utf8(line).unwrap();
    let (start, rest) = line.trim_end().split_at(1);
    match start {
        "+" | ":" => rest.into(),
        "$" => {
            let text = connection.receive_exactly(rest.parse::<usize>().unwrap() + 2);
            String::from_utf8(text).unwrap().trim_end().into()
        }
        "*" => {
            let count = rest.parse().unwrap();
            let values: Vec<_> = (0..count).map(|_| read_value(connection)).collect();
            format!("[{}]", values.join(" "))
        }
        _ => panic!("a reply starts with {line:?}"),
    }
}

fn command_info(connection: &mut Connection, name: &str) -> Vec<String> {
    run(
        connection,
        &format!("COMMAND INFO {name}"),
        b"*1\r\n*10\r\n",
    );
    (0..10).map(|_| read_value(connection)).collect()
}

fn sorted(list: &str) -> String {
    let mut words: Vec<_> = list.trim_matches(['[', ']']).split(' ').collect();
    words.sort();
    words.join(" ")
}

fn check_info(commands: &[(&str, i64, &str, [i64; 3])]) {
    on_connection(|connection| {
        for (name, arity, flags, keys) in commands {
            let info = command_info(connection, name);
            assert_eq!(info[0], *name);
            assert_eq!(info[1], arity.to_string(), "arity of {name}");
            assert_eq!(sorted(&info[2]), *flags, "flags of {name}");
            assert_eq!(
                info[3..6],
                keys.map(|key| key.to_string()),
                "keys of {name}"
            );
        }
    });
}

fn check_parts(part: impl Fn(&[String]) -> String, commands: &[(&str, &str)]) {
    on_connection(|connection| {
        for (name, expected) in commands {
            assert_eq!(part(&command_info(connection, name)), *expected, "{name}");
        }
    });
}

fn check_eval_keys(line: &str) {
    on_connection(|connection| {
        run(connection, &format!("COMMAND GETKEYS {line}"), EMPTY);
    });
}

#[test]
fn command_getkeys_of_eval_without_keys() {
    on_connection(|connection| {
        let line = request(&[b"COMMAND", b"GETKEYS", b"EVAL", b"return 1", b"0"]);
        exchange(connection, &line, EMPTY);
    });
    check_eval_keys("EVAL script 0 argument");
    check_eval_keys("EVAL_RO script 0");
}

#[test]
fn command_getkeys_of_evalsha_without_keys() {
    check_eval_keys("EVALSHA hash 0");
    check_eval_keys("EVALSHA_RO hash 0");
}

#[test]
fn command_getkeys_of_fcall_without_keys() {
    check_eval_keys("FCALL function 0");
    check_eval_keys("FCALL_RO function 0");
}

#[test]
fn keys_with_many_stars() {
    on_connection(|connection| {
        let key = [b'a'; 50_000];
        set(connection, &key, b"v");
        for (count, reply) in [
            (1000, array(&[key])),
            (1001, EMPTY.to_vec()),
            (50_000, EMPTY.to_vec()),
        ] {
            println!("{count}");
            let pattern = "*?".repeat(count);
            exchange(connection, &request(&[b"KEYS", pattern.as_bytes()]), &reply);
        }
    });
}

#[test]
fn command_info_of_strings() {
    check_info(&[
        ("get", 2, "fast readonly", [1, 1, 1]),
        ("set", -3, "denyoom write", [1, 1, 1]),
        ("mset", -3, "denyoom write", [1, -1, 2]),
        ("mget", -2, "fast readonly", [1, -1, 1]),
        ("incr", 2, "denyoom fast write", [1, 1, 1]),
        ("append", 3, "denyoom fast write", [1, 1, 1]),
        ("strlen", 2, "fast readonly", [1, 1, 1]),
        ("getrange", 4, "readonly", [1, 1, 1]),
        ("setnx", 3, "denyoom fast write", [1, 1, 1]),
        ("getdel", 2, "fast write", [1, 1, 1]),
        ("incrbyfloat", 3, "denyoom fast write", [1, 1, 1]),
        ("setrange", 4, "denyoom write", [1, 1, 1]),
        ("lcs", -3, "readonly", [1, 2, 1]),
    ]);
}

#[test]
fn command_info_of_bits_and_counters() {
    check_info(&[
        ("setbit", 4, "denyoom write", [1, 1, 1]),
        ("getbit", 3, "fast readonly", [1, 1, 1]),
        ("bitcount", -2, "readonly", [1, 1, 1]),
        ("bitop", -4, "denyoom write", [2, -1, 1]),
        ("bitfield", -2, "denyoom write", [1, 1, 1]),
        ("pfadd", -2, "denyoom fast write", [1, 1, 1]),
        ("pfcount", -2, "readonly", [1, -1, 1]),
        ("pfmerge", -2, "denyoom write", [1, -1, 1]),
    ]);
}

#[test]
fn command_info_of_keys() {
    check_info(&[
        ("del", -2, "write", [1, -1, 1]),
        ("unlink", -2, "fast write", [1, -1, 1]),
        ("exists", -2, "fast readonly", [1, -1, 1]),
        ("expire", -3, "fast write", [1, 1, 1]),
        ("ttl", 2, "fast readonly", [1, 1, 1]),
        ("type", 2, "fast readonly", [1, 1, 1]),
        ("rename", 3, "write", [1, 2, 1]),
        ("copy", -3, "denyoom write", [1, 2, 1]),
        ("touch", -2, "fast readonly", [1, -1, 1]),
        ("persist", 2, "fast write", [1, 1, 1]),
        ("scan", -2, "readonly", [0, 0, 0]),
        ("keys", 2, "readonly", [0, 0, 0]),
        ("dump", 2, "readonly", [1, 1, 1]),
        ("restore", -4, "denyoom write", [1, 1, 1]),
        ("sort", -2, "denyoom movablekeys write", [1, 1, 1]),
    ]);
}

#[test]
fn command_info_of_lists() {
    check_info(&[
        ("lpush", -3, "denyoom fast write", [1, 1, 1]),
        ("rpush", -3, "denyoom fast write", [1, 1, 1]),
        ("lrange", 4, "readonly", [1, 1, 1]),
        ("lpop", -2, "fast write", [1, 1, 1]),
        ("llen", 2, "fast readonly", [1, 1, 1]),
        ("lindex", 3, "readonly", [1, 1, 1]),
        ("lset", 4, "denyoom write", [1, 1, 1]),
        ("ltrim", 4, "write", [1, 1, 1]),
        ("lrem", 4, "write", [1, 1, 1]),
        ("lmove", 5, "denyoom write", [1, 2, 1]),
        ("blpop", -3, "blocking write", [1, -2, 1]),
        ("blmove", 6, "blocking denyoom write", [1, 2, 1]),
        ("lmpop", -4, "movablekeys write", [0, 0, 0]),
    ]);
}

#[test]
fn command_info_of_sets() {
    check_info(&[
        ("sadd", -3, "denyoom fast write", [1, 1, 1]),
        ("srem", -3, "fast write", [1, 1, 1]),
        ("smembers", 2, "readonly", [1, 1, 1]),
        ("sismember", -3, "fast readonly", [1, 1, 1]),
        ("scard", 2, "fast readonly", [1, 1, 1]),
        ("spop", -2, "fast write", [1, 1, 1]),
        ("smove", 4, "fast write", [1, 2, 1]),
        ("sinter", -2, "readonly", [1, -1, 1]),
        ("sunionstore", -3, "denyoom write", [1, -1, 1]),
        ("sintercard", -3, "movablekeys readonly", [0, 0, 0]),
        ("sscan", -3, "readonly", [1, 1, 1]),
    ]);
}

#[test]
fn command_info_of_hashes() {
    check_info(&[
        ("hset", -4, "denyoom fast write", [1, 1, 1]),
        ("hget", 3, "fast readonly", [1, 1, 1]),
        ("hgetall", 2, "readonly", [1, 1, 1]),
        ("hdel", -3, "fast write", [1, 1, 1]),
        ("hmget", -3, "fast readonly", [1, 1, 1]),
        ("hexists", 3, "fast readonly", [1, 1, 1]),
        ("hincrby", 4, "denyoom fast write", [1, 1, 1]),
        ("hlen", 2, "fast readonly", [1, 1, 1]),
        ("hkeys", 2, "readonly", [1, 1, 1]),
        ("hscan", -3, "readonly", [1, 1, 1]),
    ]);
}

#[test]
fn command_info_of_sorted_sets() {
    check_info(&[
        ("zadd", -4, "denyoom fast write", [1, 1, 1]),
        ("zrem", -3, "fast write", [1, 1, 1]),
        ("zrange", -4, "readonly", [1, 1, 1]),
        ("zscore", 3, "fast readonly", [1, 1, 1]),
        ("zcard", 2, "fast readonly", [1, 1, 1]),
        ("zincrby", 4, "denyoom fast write", [1, 1, 1]),
        ("zrangebyscore", -4, "readonly", [1, 1, 1]),
        ("zrank", -3, "fast readonly", [1, 1, 1]),
        ("zpopmin", -2, "fast write", [1, 1, 1]),
        ("zunionstore", -4, "denyoom movablekeys write", [1, 1, 1]),
        ("bzpopmin", -3, "blocking fast write", [1, -2, 1]),
        ("zscan", -3, "readonly", [1, 1, 1]),
    ]);
}

#[test]
fn command_info_of_geo() {
    check_info(&[
        ("geoadd", -5, "denyoom write", [1, 1, 1]),
        ("geosearch", -7, "readonly", [1, 1, 1]),
        ("geosearchstore", -8, "denyoom write", [1, 2, 1]),
        ("geodist", -4, "readonly", [1, 1, 1]),
        ("georadius", -6, "denyoom movablekeys write", [1, 1, 1]),
    ]);
}

#[test]
fn command_info_of_streams() {
    check_info(&[
        ("xadd", -5, "denyoom fast write", [1, 1, 1]),
        ("xlen", 2, "fast readonly", [1, 1, 1]),
        ("xrange", -4, "readonly", [1, 1, 1]),
        ("xread", -4, "blocking movablekeys readonly", [0, 0, 0]),
        ("xreadgroup", -7, "blocking movablekeys write", [0, 0, 0]),
        ("xack", -4, "fast write", [1, 1, 1]),
        ("xdel", -3, "fast write", [1, 1, 1]),
        ("xtrim", -4, "write", [1, 1, 1]),
        ("xautoclaim", -6, "fast write", [1, 1, 1]),
    ]);
}

#[test]
fn command_info_of_transactions_and_scripts() {
    check_info(&[
        (
            "multi",
            1,
            "allow_busy fast loading no_multi noscript stale",
            [0, 0, 0],
        ),
        (
            "exec",
            -1,
            "loading movablekeys no_mandatory_keys noscript stale",
            [0, 0, 0],
        ),
        (
            "discard",
            1,
            "allow_busy fast loading noscript stale",
            [0, 0, 0],
        ),
        (
            "watch",
            -2,
            "allow_busy fast loading no_multi noscript stale",
            [1, -1, 1],
        ),
        (
            "unwatch",
            1,
            "allow_busy fast loading noscript stale",
            [0, 0, 0],
        ),
        (
            "eval",
            -3,
            "movablekeys no_mandatory_keys noscript skip_monitor stale",
            [0, 0, 0],
        ),
        (
            "evalsha",
            -3,
            "movablekeys no_mandatory_keys noscript skip_monitor stale",
            [0, 0, 0],
        ),
        (
            "fcall",
            -3,
            "movablekeys no_mandatory_keys noscript skip_monitor stale",
            [0, 0, 0],
        ),
    ]);
}

#[test]
fn command_info_of_channels() {
    check_info(&[
        ("subscribe", -2, "loading noscript pubsub stale", [0, 0, 0]),
        (
            "unsubscribe",
            -1,
            "loading noscript pubsub stale",
            [0, 0, 0],
        ),
        ("psubscribe", -2, "loading noscript pubsub stale", [0, 0, 0]),
        ("publish", 3, "fast loading pubsub stale", [0, 0, 0]),
        (
            "ssubscribe",
            -2,
            "loading noscript pubsub stale",
            [1, -1, 1],
        ),
        ("spublish", 3, "fast loading pubsub stale", [1, 1, 1]),
    ]);
}

#[test]
fn command_info_of_connections_and_server() {
    check_info(&[
        ("ping", -1, "fast", [0, 0, 0]),
        ("echo", 2, "fast loading stale", [0, 0, 0]),
        (
            "auth",
            -2,
            "allow_busy fast loading no_auth noscript stale",
            [0, 0, 0],
        ),
        (
            "hello",
            -1,
            "allow_busy fast loading no_auth noscript stale",
            [0, 0, 0],
        ),
        ("select", 2, "allow_busy fast loading stale", [0, 0, 0]),
        ("info", -1, "loading stale", [0, 0, 0]),
        ("dbsize", 1, "fast readonly", [0, 0, 0]),
        ("flushall", -1, "write", [0, 0, 0]),
        ("config", -2, "", [0, 0, 0]),
        ("client", -2, "", [0, 0, 0]),
        ("command", -1, "loading stale", [0, 0, 0]),
        ("cluster", -2, "", [0, 0, 0]),
        ("object", -2, "", [0, 0, 0]),
        ("wait", 3, "blocking", [0, 0, 0]),
    ]);
}

#[test]
fn command_info_categories() {
    check_parts(
        |info| sorted(&info[6]),
        &[
            ("get", "@fast @read @string"),
            ("set", "@slow @string @write"),
            ("mget", "@fast @read @string"),
            ("incr", "@fast @string @write"),
            ("del", "@keyspace @slow @write"),
            ("expire", "@fast @keyspace @write"),
            ("keys", "@dangerous @keyspace @read @slow"),
            ("lpush", "@fast @list @write"),
            ("blpop", "@blocking @list @slow @write"),
            ("sadd", "@fast @set @write"),
            ("hset", "@fast @hash @write"),
            ("hgetall", "@hash @read @slow"),
            ("zadd", "@fast @sortedset @write"),
            ("geoadd", "@geo @slow @write"),
            ("xadd", "@fast @stream @write"),
            ("pfadd", "@fast @hyperloglog @write"),
            ("setbit", "@bitmap @slow @write"),
            ("subscribe", "@pubsub @slow"),
            ("multi", "@fast @transaction"),
            ("eval", "@scripting @slow"),
            ("ping", "@connection @fast"),
            ("info", "@dangerous @slow"),
        ],
    );
}

#[test]
fn command_info_key_specifications() {
    check_parts(
        |info| info[8].clone(),
        &[
            (
                "get",
                "[[flags [RO access] begin_search [type index spec [index 1]] find_keys [type range spec [lastkey 0 keystep 1 limit 0]]]]",
            ),
            (
                "mset",
                "[[flags [OW update] begin_search [type index spec [index 1]] find_keys [type range spec [lastkey -1 keystep 2 limit 0]]]]",
            ),
            (
                "del",
                "[[flags [RM delete] begin_search [type index spec [index 1]] find_keys [type range spec [lastkey -1 keystep 1 limit 0]]]]",
            ),
            (
                "rename",
                "[[flags [RW access delete] begin_search [type index spec [index 1]] find_keys [type range spec [lastkey 0 keystep 1 limit 0]]] [flags [OW update] begin_search [type index spec [index 2]] find_keys [type range spec [lastkey 0 keystep 1 limit 0]]]]",
            ),
            (
                "blpop",
                "[[flags [RW access delete] begin_search [type index spec [index 1]] find_keys [type range spec [lastkey -2 keystep 1 limit 0]]]]",
            ),
            (
                "bitop",
                "[[flags [OW update] begin_search [type index spec [index 2]] find_keys [type range spec [lastkey 0 keystep 1 limit 0]]] [flags [RO access] begin_search [type index spec [index 3]] find_keys [type range spec [lastkey -1 keystep 1 limit 0]]]]",
            ),
            (
                "lmove",
                "[[flags [RW access delete] begin_search [type index spec [index 1]] find_keys [type range spec [lastkey 0 keystep 1 limit 0]]] [flags [RW insert] begin_search [type index spec [index 2]] find_keys [type range spec [lastkey 0 keystep 1 limit 0]]]]",
            ),
            (
                "zunionstore",
                "[[flags [OW update] begin_search [type index spec [index 1]] find_keys [type range spec [lastkey 0 keystep 1 limit 0]]] [flags [RO access] begin_search [type index spec [index 2]] find_keys [type keynum spec [keynumidx 0 firstkey 1 keystep 1]]]]",
            ),
            (
                "sintercard",
                "[[flags [RO access] begin_search [type index spec [index 1]] find_keys [type keynum spec [keynumidx 0 firstkey 1 keystep 1]]]]",
            ),
            (
                "xread",
                "[[flags [RO access] begin_search [type keyword spec [keyword STREAMS startfrom 1]] find_keys [type range spec [lastkey -1 keystep 1 limit 2]]]]",
            ),
            (
                "xreadgroup",
                "[[flags [RO access] begin_search [type keyword spec [keyword STREAMS startfrom 4]] find_keys [type range spec [lastkey -1 keystep 1 limit 2]]]]",
            ),
            (
                "hset",
                "[[flags [RW update] begin_search [type index spec [index 1]] find_keys [type range spec [lastkey 0 keystep 1 limit 0]]]]",
            ),
            (
                "lpush",
                "[[flags [RW insert] begin_search [type index spec [index 1]] find_keys [type range spec [lastkey 0 keystep 1 limit 0]]]]",
            ),
            (
                "sadd",
                "[[flags [RW insert] begin_search [type index spec [index 1]] find_keys [type range spec [lastkey 0 keystep 1 limit 0]]]]",
            ),
            (
                "zadd",
                "[[flags [RW update] begin_search [type index spec [index 1]] find_keys [type range spec [lastkey 0 keystep 1 limit 0]]]]",
            ),
            (
                "smembers",
                "[[flags [RO access] begin_search [type index spec [index 1]] find_keys [type range spec [lastkey 0 keystep 1 limit 0]]]]",
            ),
            ("publish", "[]"),
            (
                "spublish",
                "[[flags [not_key] begin_search [type index spec [index 1]] find_keys [type range spec [lastkey 0 keystep 1 limit 0]]]]",
            ),
            ("ping", "[]"),
        ],
    );
}
