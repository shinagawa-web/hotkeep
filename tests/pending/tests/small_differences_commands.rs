use support::{Connection, OK, exchange, on_connection, request, run, set};

const WRONG_TYPE: &[u8] = b"-WRONGTYPE Key is not a valid HyperLogLog string value.\r\n";
const DAMAGED: &[u8] = b"-INVALIDOBJ Corrupted HLL object detected\r\n";

enum Value {
    One(String),
    List(char, Vec<Value>),
}

impl Value {
    fn start(&self) -> char {
        match self {
            Value::One(_) => '$',
            Value::List(start, _) => *start,
        }
    }

    fn values(&self) -> &[Value] {
        match self {
            Value::One(text) => panic!("{text:?} is not a list"),
            Value::List(_, values) => values,
        }
    }

    fn text(&self) -> &str {
        match self {
            Value::One(text) => text,
            Value::List(start, _) => panic!("a list that starts with {start:?} is not a text"),
        }
    }

    fn sorted(&self) -> String {
        let mut texts: Vec<_> = self.values().iter().map(Value::text).collect();
        texts.sort();
        texts.join(" ")
    }
}

fn read_value(connection: &mut Connection) -> Value {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let line = String::from_utf8(line).unwrap();
    let (start, rest) = line.trim_end().split_at(1);
    let count = match start {
        "+" | ":" => return Value::One(rest.into()),
        "$" => {
            let length = rest.parse().unwrap();
            let text = connection.receive_exactly(length);
            connection.expect_reply(b"\r\n");
            return Value::One(String::from_utf8(text).unwrap());
        }
        "*" | "~" => rest.parse().unwrap(),
        "%" => 2 * rest.parse::<usize>().unwrap(),
        _ => panic!("a reply starts with {line:?}"),
    };
    let values = (0..count).map(|_| read_value(connection)).collect();
    Value::List(start.chars().next().unwrap(), values)
}

fn ask(connection: &mut Connection, line: &str) -> Value {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    read_value(connection)
}

fn check_tips(names: &[&str], tips: &str) {
    on_connection(|connection| {
        for name in names {
            let info = ask(connection, &format!("COMMAND INFO {name}"));
            assert_eq!(info.values()[0].values()[7].sorted(), tips, "{name}");
        }
    });
}

fn check_sorted(pattern: &str) {
    on_connection(|connection| {
        let settings = ask(connection, &format!("CONFIG GET {pattern}"));
        let names: Vec<_> = settings
            .values()
            .iter()
            .step_by(2)
            .map(Value::text)
            .collect();
        assert!(names.len() > 1, "{names:?}");
        assert!(names.is_sorted(), "{names:?}");
    });
}

fn check_set_twice(words: &[&str], name: &str) {
    let words: Vec<_> = ["CONFIG", "SET"]
        .iter()
        .chain(words)
        .map(|word| word.as_bytes())
        .collect();
    let reply = format!(
        "-ERR CONFIG SET failed (possibly related to argument '{name}') - duplicate parameter\r\n"
    );
    on_connection(|connection| exchange(connection, &request(&words), reply.as_bytes()));
}

fn check_encoding_byte(key: &str, lines: &[&str]) {
    for byte in *b"x\0\x02\xff" {
        println!("byte {byte}");
        on_connection(|connection| {
            ask(connection, &format!("DEL {key}"));
            run(connection, &format!("PFADD {key} a b"), b":1\r\n");
            connection.send(&request(&[b"SETRANGE", key.as_bytes(), b"4", &[byte]]));
            read_value(connection);
            for line in lines {
                println!("{line}");
                run(connection, line, WRONG_TYPE);
            }
        });
    }
}

#[test]
fn config_set_with_the_same_setting_twice() {
    check_set_twice(&["maxmemory", "0", "maxmemory", "0"], "maxmemory");
}

#[test]
fn config_set_with_the_same_setting_in_capitals() {
    check_set_twice(&["maxmemory", "0", "MAXMEMORY", "0"], "MAXMEMORY");
}

#[test]
fn config_set_with_a_password_twice() {
    check_set_twice(&["requirepass", "", "requirepass", ""], "requirepass");
}

#[test]
fn config_set_twice_with_a_wrong_value() {
    check_set_twice(&["maxmemory", "x", "maxmemory", "0"], "maxmemory");
    check_set_twice(&["maxmemory", "0", "maxmemory", "x"], "maxmemory");
}

#[test]
fn config_set_with_both_names_of_a_setting() {
    on_connection(|connection| {
        let line = "CONFIG SET lua-time-limit 5000 busy-reply-threshold 5000";
        run(connection, line, OK);
    });
}

#[test]
fn config_set_finds_an_unknown_setting_before_a_wrong_value() {
    on_connection(|connection| {
        run(
            connection,
            "CONFIG SET maxmemory x nope 0",
            b"-ERR Unknown option or number of arguments for CONFIG SET - 'nope'\r\n",
        );
    });
}

#[test]
fn config_get_of_all_is_sorted() {
    check_sorted("*");
}

#[test]
fn config_get_of_a_pattern_is_sorted() {
    check_sorted("c*");
    check_sorted("*e*");
}

#[test]
fn config_get_in_resp3_is_sorted() {
    on_connection(|connection| {
        ask(connection, "HELLO 3");
        let settings = ask(connection, "CONFIG GET *");
        assert_eq!(settings.start(), '%');
        let names = settings.values().iter().step_by(2).map(Value::text);
        assert!(names.is_sorted());
    });
}

#[test]
fn command_info_in_resp3_has_sets() {
    on_connection(|connection| {
        ask(connection, "HELLO 3");
        for name in ["get", "mget", "ping", "set"] {
            let info = ask(connection, &format!("COMMAND INFO {name}"));
            let parts = info.values()[0].values();
            assert_eq!(parts[7].start(), '~', "tips of {name}");
            assert_eq!(parts[8].start(), '~', "key places of {name}");
        }
    });
}

#[test]
fn command_in_resp3_has_sets() {
    on_connection(|connection| {
        ask(connection, "HELLO 3");
        for command in ask(connection, "COMMAND").values() {
            let parts = command.values();
            let name = parts[0].text();
            assert_eq!(parts[7].start(), '~', "tips of {name}");
            assert_eq!(parts[8].start(), '~', "key places of {name}");
        }
    });
}

#[test]
fn tips_of_changing_replies() {
    check_tips(
        &[
            "dump",
            "hrandfield",
            "hscan",
            "lastsave",
            "migrate",
            "pttl",
            "spop",
            "srandmember",
            "sscan",
            "time",
            "ttl",
            "xadd",
            "xautoclaim",
            "xclaim",
            "xpending",
            "xtrim",
            "zrandmember",
            "zscan",
        ],
        "nondeterministic_output",
    );
}

#[test]
fn tips_of_changing_orders() {
    check_tips(
        &[
            "command", "hgetall", "hkeys", "hvals", "sdiff", "sinter", "smembers", "sunion",
        ],
        "nondeterministic_output_order",
    );
    check_tips(
        &["keys"],
        "nondeterministic_output_order request_policy:all_shards",
    );
}

#[test]
fn tips_of_info_randomkey_and_scan() {
    check_tips(
        &["info", "randomkey"],
        "nondeterministic_output request_policy:all_shards response_policy:special",
    );
    check_tips(
        &["scan"],
        "nondeterministic_output request_policy:special response_policy:special",
    );
}

#[test]
fn tips_of_commands_for_all_shards() {
    check_tips(
        &["wait", "waitaof"],
        "request_policy:all_shards response_policy:agg_min",
    );
    check_tips(
        &["dbsize"],
        "request_policy:all_shards response_policy:agg_sum",
    );
    check_tips(
        &["flushall", "flushdb", "ping"],
        "request_policy:all_shards response_policy:all_succeeded",
    );
}

#[test]
fn tips_of_commands_with_many_keys() {
    check_tips(&["mget"], "request_policy:multi_shard");
    check_tips(
        &["del", "exists", "touch", "unlink"],
        "request_policy:multi_shard response_policy:agg_sum",
    );
    check_tips(
        &["mset", "msetex"],
        "request_policy:multi_shard response_policy:all_succeeded",
    );
}

#[test]
fn pfcount_with_a_damaged_encoding() {
    check_encoding_byte("counted", &["PFCOUNT counted", "PFCOUNT none counted"]);
}

#[test]
fn pfadd_with_a_damaged_encoding() {
    check_encoding_byte("added", &["PFADD added c", "PFADD added"]);
}

#[test]
fn pfmerge_with_a_damaged_encoding() {
    check_encoding_byte("merged", &["PFMERGE target merged", "PFMERGE merged"]);
}

#[test]
fn unused_byte_of_a_hyperloglog() {
    on_connection(|connection| {
        run(connection, "PFADD unused a b", b":1\r\n");
        connection.send(&request(&[b"SETRANGE", b"unused", b"7", b"x"]));
        read_value(connection);
        run(connection, "PFCOUNT unused", b":2\r\n");
    });
}

#[test]
fn hyperloglog_without_registers() {
    on_connection(|connection| {
        let header = b"HYLL\x01\0\0\0\0\0\0\0\0\0\0\0";
        set(connection, b"header", header);
        run(connection, "PFCOUNT header", b":0\r\n");
        run(connection, "PFADD header c", DAMAGED);
    });
}

#[test]
fn object_help() {
    let lines = [
        "OBJECT <subcommand> [<arg> [value] [opt] ...]. Subcommands are:",
        "ENCODING <key>",
        "    Return the kind of internal representation used in order to store the value",
        "    associated with a <key>.",
        "FREQ <key>",
        "    Return the access frequency index of the <key>. The returned integer is",
        "    proportional to the logarithm of the recent access frequency of the key.",
        "IDLETIME <key>",
        "    Return the idle time of the <key>, that is the approximated number of",
        "    seconds elapsed since the last access to the key.",
        "REFCOUNT <key>",
        "    Return the number of references of the value associated with the specified",
        "    <key>.",
        "HELP",
        "    Print this help.",
    ];
    let mut reply = format!("*{}\r\n", lines.len());
    for line in lines {
        reply += &format!("+{line}\r\n");
    }
    on_connection(|connection| run(connection, "OBJECT HELP", reply.as_bytes()));
}
