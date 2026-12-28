use std::time::{SystemTime, UNIX_EPOCH};
use support::{Connection, MISSING, OK, bulk, check, on_connection, request, run};

const RESP3_MISSING: &[u8] = b"_\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const DEFAULT: &[u8] = b"$7\r\ndefault\r\n";
const SETTINGS: [&str; 5] = [
    "appendonly",
    "databases",
    "maxmemory",
    "maxmemory-policy",
    "save",
];

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    line.truncate(line.len() - 2);
    String::from_utf8(line).unwrap()
}

fn read_number(connection: &mut Connection, start: char) -> u64 {
    let line = read_line(connection);
    match line.strip_prefix(start).map(str::parse) {
        Some(Ok(number)) => number,
        _ => panic!("expected a number after {start:?}, received {line:?}"),
    }
}

fn read_text(connection: &mut Connection) -> String {
    let length = read_number(connection, '$') as usize;
    let mut text = connection.receive_exactly(length);
    connection.expect_reply(b"\r\n");
    text.truncate(length);
    String::from_utf8(text).unwrap()
}

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn hello_3(connection: &mut Connection) {
    send(connection, "HELLO 3");
    connection.send(&request(&[b"PING", b"the-reply"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&bulk(b"the-reply")) {
        reply.extend(connection.receive_exactly(1));
    }
    assert!(reply.starts_with(b"%"), "HELLO 3 was not answered in RESP3");
}

fn now() -> u64 {
    let time = SystemTime::now().duration_since(UNIX_EPOCH);
    time.unwrap().as_secs()
}

fn read_time(connection: &mut Connection, before: u64) {
    connection.expect_reply(b"*2\r\n");
    let seconds: u64 = read_text(connection).parse().unwrap();
    let micros: u64 = read_text(connection).parse().unwrap();
    let after = now();
    assert!(
        (before - 1..=after + 1).contains(&seconds),
        "TIME gave {seconds}, the clock went from {before} to {after}"
    );
    assert!(micros < 1_000_000, "TIME gave {micros} microseconds");
}

fn read_last_save(connection: &mut Connection) {
    let seconds = read_number(connection, ':');
    let now = now();
    assert!(seconds <= now + 1, "LASTSAVE gave {seconds} at {now}");
}

fn read_settings(connection: &mut Connection, start: &str, names: &[&str]) {
    connection.expect_reply(start.as_bytes());
    let mut received = Vec::new();
    for _ in names {
        let name = read_text(connection);
        let value = read_text(connection);
        let right = match name.as_str() {
            "appendonly" => ["yes", "no"].contains(&value.as_str()),
            "databases" => value.parse().is_ok_and(|count: u64| count > 0),
            "maxmemory" => value.parse::<u64>().is_ok(),
            "maxmemory-policy" => !value.is_empty(),
            _ => true,
        };
        assert!(right, "the value of {name} is {value:?}");
        received.push(name);
    }
    received.sort();
    let mut names = names.to_vec();
    names.sort();
    assert_eq!(received, names);
}

fn check_refused(line: &str, error: &str) {
    check(&[
        (line, error.as_bytes()),
        ("MULTI", OK),
        (line, error.as_bytes()),
        ("EXEC", ABORTED),
    ]);
}

#[test]
fn time() {
    on_connection(|connection| {
        for line in ["TIME", "time"] {
            let before = now();
            send(connection, line);
            read_time(connection, before);
        }
        hello_3(connection);
        let before = now();
        send(connection, "TIME");
        read_time(connection, before);
    });
}

#[test]
fn last_save() {
    on_connection(|connection| {
        for line in ["LASTSAVE", "lastsave"] {
            send(connection, line);
            read_last_save(connection);
        }
        hello_3(connection);
        send(connection, "LASTSAVE");
        read_last_save(connection);
    });
}

#[test]
fn acl_whoami() {
    on_connection(|connection| {
        run(connection, "ACL WHOAMI", DEFAULT);
        run(connection, "acl whoami", DEFAULT);
        run(connection, "CLIENT SETNAME app", OK);
        hello_3(connection);
        run(connection, "ACL WHOAMI", DEFAULT);
    });
}

#[test]
fn time_last_save_and_user_inside_a_transaction() {
    on_connection(|connection| {
        let before = now();
        run(connection, "MULTI", OK);
        for line in ["TIME", "LASTSAVE", "ACL WHOAMI"] {
            run(connection, line, QUEUED);
        }
        send(connection, "EXEC");
        connection.expect_reply(b"*3\r\n");
        read_time(connection, before);
        read_last_save(connection);
        connection.expect_reply(DEFAULT);
    });
}

#[test]
fn memory_usage() {
    on_connection(|connection| {
        run(connection, "SET usage-string value", OK);
        run(connection, "SET usage-empty ", OK);
        run(connection, "RPUSH usage-list a b", b":2\r\n");
        run(connection, "HSET usage-hash field value", b":1\r\n");
        run(connection, "SADD usage-set a b", b":2\r\n");
        run(connection, "ZADD usage-sorted 1 a", b":1\r\n");
        for key in ["string", "empty", "list", "hash", "set", "sorted"] {
            for line in [
                format!("MEMORY USAGE usage-{key}"),
                format!("memory usage usage-{key}"),
                format!("MEMORY USAGE usage-{key} SAMPLES 5"),
                format!("MEMORY USAGE usage-{key} samples 0"),
            ] {
                send(connection, &line);
                assert!(read_number(connection, ':') > 0, "{line} gave 0");
            }
        }
    });
}

#[test]
fn memory_usage_of_a_missing_key() {
    on_connection(|connection| {
        run(connection, "MEMORY USAGE usage-never-set", MISSING);
        run(
            connection,
            "MEMORY USAGE usage-never-set SAMPLES 5",
            MISSING,
        );
        run(connection, "SET usage-deleted value", OK);
        run(connection, "DEL usage-deleted", b":1\r\n");
        run(connection, "MEMORY USAGE usage-deleted", MISSING);
        hello_3(connection);
        run(connection, "MEMORY USAGE usage-never-set", RESP3_MISSING);
    });
}

#[test]
fn memory_usage_with_wrong_options() {
    on_connection(|connection| {
        run(connection, "SET usage-options value", OK);
        for key in ["usage-options", "usage-never-set"] {
            for (options, error) in [
                ("text", SYNTAX),
                ("5", SYNTAX),
                ("SAMPLES", SYNTAX),
                ("SAMPLES -1", SYNTAX),
                ("SAMPLES five", NOT_A_NUMBER),
                ("SAMPLES 1.5", NOT_A_NUMBER),
                ("SAMPLES 5 text", SYNTAX),
                ("SAMPLES five text", NOT_A_NUMBER),
                ("text SAMPLES five", SYNTAX),
            ] {
                run(connection, &format!("MEMORY USAGE {key} {options}"), error);
            }
        }
    });
}

#[test]
fn memory_usage_inside_a_transaction() {
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        for line in [
            "SET usage-inside value",
            "MEMORY USAGE usage-inside",
            "MEMORY USAGE usage-never-set",
            "MEMORY USAGE usage-inside text",
        ] {
            run(connection, line, QUEUED);
        }
        send(connection, "EXEC");
        connection.expect_reply(b"*4\r\n+OK\r\n");
        assert!(read_number(connection, ':') > 0);
        connection.expect_reply(&[MISSING, SYNTAX].concat());
    });
}

#[test]
fn config_get() {
    on_connection(|connection| {
        for (kind, one, five) in [
            ("RESP2", "*2\r\n", "*10\r\n"),
            ("RESP3", "%1\r\n", "%5\r\n"),
        ] {
            if kind == "RESP3" {
                hello_3(connection);
            }
            for name in SETTINGS {
                for line in [
                    format!("CONFIG GET {name}"),
                    format!("config get {name}"),
                    format!("CONFIG GET {}", name.to_uppercase()),
                ] {
                    send(connection, &line);
                    read_settings(connection, one, &[name]);
                }
            }
            send(connection, &format!("CONFIG GET {}", SETTINGS.join(" ")));
            read_settings(connection, five, &SETTINGS);
        }
    });
}

#[test]
fn config_get_with_unknown_and_repeated_names() {
    on_connection(|connection| {
        run(connection, "CONFIG GET nope", b"*0\r\n");
        run(connection, "CONFIG GET nope other", b"*0\r\n");
        send(connection, "CONFIG GET nope save");
        read_settings(connection, "*2\r\n", &["save"]);
        send(connection, "CONFIG GET save databases SAVE save");
        read_settings(connection, "*4\r\n", &["databases", "save"]);
        hello_3(connection);
        run(connection, "CONFIG GET nope", b"%0\r\n");
    });
}

#[test]
fn config_get_inside_a_transaction() {
    on_connection(|connection| {
        for (start, empty) in [("*2\r\n", "*0\r\n"), ("%1\r\n", "%0\r\n")] {
            run(connection, "MULTI", OK);
            run(connection, "CONFIG GET maxmemory", QUEUED);
            run(connection, "CONFIG GET nope", QUEUED);
            send(connection, "EXEC");
            connection.expect_reply(b"*2\r\n");
            read_settings(connection, start, &["maxmemory"]);
            connection.expect_reply(empty.as_bytes());
            hello_3(connection);
        }
    });
}

#[test]
fn a_wrong_number_of_arguments() {
    for (line, name) in [
        ("TIME text", "time"),
        ("time a b", "time"),
        ("LASTSAVE text", "lastsave"),
        ("ACL", "acl"),
        ("ACL WHOAMI text", "acl|whoami"),
        ("acl whoami text", "acl|whoami"),
        ("MEMORY", "memory"),
        ("MEMORY USAGE", "memory|usage"),
        ("CONFIG", "config"),
        ("CONFIG GET", "config|get"),
    ] {
        let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
        check_refused(line, &error);
    }
}

#[test]
fn an_unknown_subcommand() {
    for name in ["ACL", "MEMORY", "CONFIG"] {
        for subcommand in ["NOPE", "nope"] {
            let error = format!("-ERR unknown subcommand '{subcommand}'. Try {name} HELP.\r\n");
            check_refused(&format!("{name} {subcommand}"), &error);
            check_refused(&format!("{name} {subcommand} a b"), &error);
        }
    }
}
