use std::collections::HashSet;

use support::{Connection, OK, check, on_connection, request, run};

const SYNTAX_ERROR: &[u8] = b"-ERR syntax error\r\n";
const EMPTY: &[u8] = b"*0\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const CATEGORIES: [&str; 21] = [
    "keyspace",
    "read",
    "write",
    "set",
    "sortedset",
    "list",
    "hash",
    "string",
    "bitmap",
    "hyperloglog",
    "geo",
    "stream",
    "pubsub",
    "admin",
    "fast",
    "slow",
    "blocking",
    "dangerous",
    "connection",
    "transaction",
    "scripting",
];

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
        "*" => count,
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

fn names(connection: &mut Connection, filter: &str) -> HashSet<String> {
    let reply = ask(connection, &format!("COMMAND LIST{filter}"));
    let mut lines = reply.lines();
    let count = lines.next().unwrap().strip_prefix('*').expect(&reply);
    let names: HashSet<_> = lines.skip(1).step_by(2).map(String::from).collect();
    assert_eq!(names.len().to_string(), count, "a name of {filter} twice");
    names
}

fn check_filter(filter: &str, wanted: &[&str], others: &[&str]) {
    on_connection(|connection| {
        let names = names(connection, &format!(" FILTERBY {filter}"));
        for name in wanted {
            assert!(names.contains(*name), "no {name} for {filter}: {names:?}");
        }
        for name in others {
            assert!(!names.contains(*name), "{name} for {filter}: {names:?}");
        }
    });
}

#[test]
fn all_names() {
    on_connection(|connection| {
        let names = names(connection, "");
        for name in ["get", "set", "config", "config|get", "command|list"] {
            assert!(names.contains(name), "no {name} in {names:?}");
        }
        let commands = names.iter().filter(|name| !name.contains('|')).count();
        assert_eq!(ask(connection, "COMMAND COUNT"), format!(":{commands}\r\n"));
    });
}

#[test]
fn names_of_every_category() {
    on_connection(|connection| {
        let all = names(connection, "");
        let describe = |name: &String| {
            let reply = ask(connection, &format!("COMMAND INFO {name}"));
            let entry = reply.split("*10\r\n").nth(1);
            (name.clone(), entry.expect(name).to_string())
        };
        let described: Vec<_> = all.iter().map(describe).collect();
        for category in CATEGORIES {
            let flag = format!("+@{category}\r\n");
            let wanted = described.iter().filter(|(_, entry)| entry.contains(&flag));
            let wanted: HashSet<_> = wanted.map(|(name, _)| name.clone()).collect();
            assert!(!wanted.is_empty(), "no command of {category}");
            let found = names(connection, &format!(" FILTERBY ACLCAT {category}"));
            assert_eq!(found, wanted, "{category}");
        }
    });
}

#[test]
fn some_names_of_categories() {
    check_filter("ACLCAT scripting", &["eval", "script|kill"], &["set"]);
    check_filter("aclcat READ", &["get", "xinfo|stream"], &["set", "xinfo"]);
    check_filter("ACLCAT set", &["sadd", "sort"], &["set", "zadd"]);
}

#[test]
fn unknown_categories_and_modules() {
    on_connection(|connection| {
        for filter in [
            "ACLCAT nope",
            "ACLCAT @read",
            "ACLCAT rea",
            "ACLCAT all",
            "ACLCAT ",
            "MODULE nope",
            "module ",
        ] {
            run(
                connection,
                &format!("COMMAND LIST FILTERBY {filter}"),
                EMPTY,
            );
        }
    });
}

#[test]
fn patterns() {
    check_filter("PATTERN config", &["config"], &["config|get"]);
    check_filter("PATTERN config*", &["config", "config|get"], &["get"]);
    check_filter(
        "PATTERN config|*",
        &["config|get", "config|set"],
        &["config"],
    );
    check_filter(
        "PATTERN cl*help",
        &["client|help", "cluster|help"],
        &["client", "config|help"],
    );
    check_filter("pattern CONFIG|?ET", &["config|get"], &["config|resetstat"]);
    check_filter("PATTERN [gs]et", &["get", "set"], &["getset", "config|get"]);
}

#[test]
fn patterns_of_one_name_or_none() {
    check(&[
        ("COMMAND LIST FILTERBY PATTERN get", b"*1\r\n$3\r\nget\r\n"),
        (
            "command list filterby pattern GE\\T",
            b"*1\r\n$3\r\nget\r\n",
        ),
        ("COMMAND LIST FILTERBY PATTERN nope*", EMPTY),
        ("COMMAND LIST FILTERBY PATTERN get|*", EMPTY),
        ("COMMAND LIST FILTERBY PATTERN ", EMPTY),
    ]);
}

#[test]
fn wrong_words() {
    on_connection(|connection| {
        for words in [
            "nope",
            "FILTERBY",
            "FILTERBY ACLCAT",
            "FILTERBY PATTERN",
            "FILTERBY MODULE",
            "FILTERBY nope read",
            "nope ACLCAT read",
            "FILTERBY ACLCAT read write",
            "FILTERBY PATTERN get FILTERBY PATTERN set",
        ] {
            run(connection, &format!("COMMAND LIST {words}"), SYNTAX_ERROR);
        }
    });
}

#[test]
fn list_inside_a_transaction() {
    check(&[
        ("MULTI", OK),
        ("COMMAND LIST FILTERBY PATTERN get", QUEUED),
        ("COMMAND LIST nope", QUEUED),
        ("EXEC", b"*2\r\n*1\r\n$3\r\nget\r\n-ERR syntax error\r\n"),
    ]);
}

#[test]
fn entry_of_list() {
    on_connection(|connection| {
        let entry = "*1\r\n*10\r\n$12\r\ncommand|list\r\n:-2\r\n*2\r\n+loading\r\n+stale\r\n\
            :0\r\n:0\r\n:0\r\n*2\r\n+@slow\r\n+@connection\r\n\
            *1\r\n$29\r\nnondeterministic_output_order\r\n*0\r\n*0\r\n";
        run(connection, "COMMAND INFO command|list", entry.as_bytes());
    });
}
