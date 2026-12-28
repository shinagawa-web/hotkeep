use support::{
    Connection, OK, bulk, check, exchange, on_connection, on_connections, request, run, set,
};

const ONE: &[u8] = b":1\r\n";
const EMPTY: &[u8] = b"$0\r\n\r\n";
const NO_TEXT: &[u8] = b"-ERR The specified keys must contain string values\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const LENGTH_AND_INDEXES: &[u8] =
    b"-ERR If you want both the length and indexes, please just use IDX.\r\n";
const ARGUMENTS: &[u8] = b"-ERR wrong number of arguments for 'lcs' command\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const RUN: &[u8] = b"*1\r\n+PONG\r\n";
const NOT_RUN: &[u8] = b"*-1\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";

type Match = (usize, usize, usize);

fn hello_3(connection: &mut Connection) {
    let end = bulk(b"end of hello");
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"end of hello"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
}

fn check_watched(steps: &[(&str, &str, &[u8], bool)]) {
    on_connections(2, |connections| {
        for (key, line, reply, changes) in steps {
            println!("{line}");
            run(&mut connections[0], &format!("WATCH {key}"), OK);
            run(&mut connections[1], line, reply);
            run(&mut connections[0], "MULTI", OK);
            run(&mut connections[0], "PING", QUEUED);
            let result = if *changes { NOT_RUN } else { RUN };
            run(&mut connections[0], "EXEC", result);
        }
    });
}

fn matches(found: &[Match], with_length: bool, total: usize) -> Vec<u8> {
    let mut reply = format!("*4\r\n$7\r\nmatches\r\n*{}\r\n", found.len());
    for (first, second, length) in found {
        reply += if with_length { "*3\r\n" } else { "*2\r\n" };
        for start in [first, second] {
            reply += &format!("*2\r\n:{start}\r\n:{}\r\n", start + length - 1);
        }
        if with_length {
            reply += &format!(":{length}\r\n");
        }
    }
    reply += &format!("$3\r\nlen\r\n:{total}\r\n");
    reply.into_bytes()
}

fn set_texts(connection: &mut Connection, name: &str) {
    run(connection, &format!("SET {name}-a ohmytext"), OK);
    run(connection, &format!("SET {name}-b mynewtext"), OK);
}

#[test]
fn text_and_length() {
    on_connection(|connection| {
        set_texts(connection, "text");
        run(connection, "LCS text-a text-b", &bulk(b"mytext"));
        run(connection, "LCS text-b text-a", &bulk(b"mytext"));
        run(connection, "LCS text-a text-b LEN", b":6\r\n");
        run(connection, "lcs text-a text-b len", b":6\r\n");
        run(connection, "LCS text-a text-b LEN LEN", b":6\r\n");
        run(connection, "LCS text-a text-a", &bulk(b"ohmytext"));
    });
}

#[test]
fn matches_from_the_last_to_the_first() {
    let both = [(4, 5, 4), (2, 0, 2)];
    on_connection(|connection| {
        set_texts(connection, "idx");
        for (options, found, with_length) in [
            ("IDX", &both[..], false),
            ("idx", &both, false),
            ("IDX IDX", &both, false),
            ("IDX WITHMATCHLEN", &both, true),
            ("WITHMATCHLEN IDX", &both, true),
            ("IDX MINMATCHLEN 2", &both, false),
            ("IDX MINMATCHLEN 3", &both[..1], false),
            ("IDX MINMATCHLEN 4 WITHMATCHLEN", &both[..1], true),
            ("minmatchlen 4 withmatchlen idx", &both[..1], true),
            ("IDX MINMATCHLEN 5", &[], false),
            ("IDX MINMATCHLEN 0", &both, false),
            ("IDX MINMATCHLEN -5", &both, false),
            ("IDX MINMATCHLEN 4 MINMATCHLEN 1", &both, false),
        ] {
            println!("{options}");
            let reply = matches(found, with_length, 6);
            run(connection, &format!("LCS idx-a idx-b {options}"), &reply);
        }
        let reply = matches(&[(0, 0, 8)], false, 8);
        run(connection, "LCS idx-a idx-a IDX", &reply);
    });
}

#[test]
fn match_options_without_idx() {
    on_connection(|connection| {
        set_texts(connection, "no-idx");
        for options in ["WITHMATCHLEN", "MINMATCHLEN 5"] {
            let line = format!("LCS no-idx-a no-idx-b {options}");
            run(connection, &line, &bulk(b"mytext"));
            run(connection, &format!("{line} LEN"), b":6\r\n");
        }
    });
}

#[test]
fn which_of_several_texts() {
    let cases: [(&str, &str, &str, &[Match]); 5] = [
        ("ab", "ba", "b", &[(1, 0, 1)]),
        ("ba", "ab", "a", &[(1, 0, 1)]),
        ("axbxc", "aybyc", "abc", &[(4, 4, 1), (2, 2, 1), (0, 0, 1)]),
        ("aXa", "a", "a", &[(2, 0, 1)]),
        ("a", "aXa", "a", &[(0, 2, 1)]),
    ];
    on_connection(|connection| {
        for (first, second, text, found) in cases {
            println!("{first} and {second}");
            run(connection, &format!("SET which-a {first}"), OK);
            run(connection, &format!("SET which-b {second}"), OK);
            run(connection, "LCS which-a which-b", &bulk(text.as_bytes()));
            let reply = matches(found, false, text.len());
            run(connection, "LCS which-a which-b IDX", &reply);
        }
    });
}

#[test]
fn missing_and_empty_keys() {
    let none = matches(&[], false, 0);
    on_connection(|connection| {
        run(connection, "SET none-a text", OK);
        run(connection, "SET none-empty ", OK);
        for keys in [
            "none-a none-missing",
            "none-missing none-a",
            "none-missing none-missing",
            "none-a none-empty",
            "none-empty none-a",
        ] {
            println!("{keys}");
            run(connection, &format!("LCS {keys}"), EMPTY);
            run(connection, &format!("LCS {keys} LEN"), b":0\r\n");
            run(connection, &format!("LCS {keys} IDX"), &none);
            run(connection, &format!("LCS {keys} IDX WITHMATCHLEN"), &none);
        }
        run(connection, "EXISTS none-missing", b":0\r\n");
    });
}

#[test]
fn bytes_that_are_not_text() {
    on_connection(|connection| {
        set(connection, b"bytes\xff-a", b"\x00\xff\r\nab");
        set(connection, b"bytes\xff-b", b"\xff\r\nzb");
        let lcs = request(&[b"LCS", b"bytes\xff-a", b"bytes\xff-b"]);
        exchange(connection, &lcs, &bulk(b"\xff\r\nb"));
        run(connection, "SET numbers-a 12345", OK);
        run(connection, "SET numbers-b 2345", OK);
        run(connection, "LCS numbers-a numbers-b", &bulk(b"2345"));
    });
}

#[test]
fn long_values() {
    let first = [vec![b'a'; 1000], vec![b'b'; 500]].concat();
    let second = [vec![b'b'; 700], vec![b'a'; 900]].concat();
    on_connection(|connection| {
        set(connection, b"long-a", &first);
        set(connection, b"long-b", &second);
        run(connection, "LCS long-a long-b", &bulk(&[b'a'; 900]));
        let reply = matches(&[(100, 700, 900)], true, 900);
        run(connection, "LCS long-a long-b IDX WITHMATCHLEN", &reply);
    });
}

#[test]
fn errors() {
    on_connection(|connection| {
        set_texts(connection, "error");
        for (options, error) in [
            ("OTHER", SYNTAX),
            ("MINMATCHLEN", SYNTAX),
            ("OTHER MINMATCHLEN x", SYNTAX),
            ("LEN IDX OTHER", SYNTAX),
            ("MINMATCHLEN x", NOT_A_NUMBER),
            ("MINMATCHLEN x OTHER", NOT_A_NUMBER),
            ("IDX MINMATCHLEN 9223372036854775808", NOT_A_NUMBER),
            ("LEN IDX MINMATCHLEN 1.5", NOT_A_NUMBER),
            ("LEN IDX", LENGTH_AND_INDEXES),
            ("IDX LEN", LENGTH_AND_INDEXES),
        ] {
            println!("{options}");
            run(connection, &format!("LCS error-a error-b {options}"), error);
        }
        run(connection, "LCS", ARGUMENTS);
        run(connection, "LCS error-a", ARGUMENTS);
    });
}

#[test]
fn wrong_types_come_before_wrong_options() {
    on_connection(|connection| {
        run(connection, "SET type-a text", OK);
        run(connection, "RPUSH type-list text", ONE);
        run(connection, "HSET type-hash field text", ONE);
        for keys in [
            "type-list type-a",
            "type-a type-list",
            "type-hash type-a",
            "type-missing type-list",
            "type-list type-missing",
        ] {
            for options in ["", " LEN", " OTHER", " LEN IDX", " MINMATCHLEN x"] {
                run(connection, &format!("LCS {keys}{options}"), NO_TEXT);
            }
        }
    });
}

#[test]
fn in_a_transaction() {
    check(&[
        ("MULTI", OK),
        ("SET multi-a one", QUEUED),
        ("SET multi-b tone", QUEUED),
        ("LCS multi-a multi-b", QUEUED),
        ("LCS multi-a multi-b LEN", QUEUED),
        ("LCS multi-a multi-b OTHER", QUEUED),
        (
            "EXEC",
            b"*5\r\n+OK\r\n+OK\r\n$3\r\none\r\n:3\r\n-ERR syntax error\r\n",
        ),
    ]);
}

#[test]
fn watched_keys_stay_the_same() {
    check(&[("SET watched-a one", OK), ("SET watched-b one", OK)]);
    check_watched(&[
        ("watched-a", "LCS watched-a watched-b LEN", b":3\r\n", false),
        ("watched-c", "LCS watched-a watched-c LEN", b":0\r\n", false),
    ]);
}

#[test]
fn after_hello_3() {
    on_connection(|connection| {
        set_texts(connection, "hello");
        hello_3(connection);
        run(connection, "LCS hello-a hello-b", &bulk(b"mytext"));
        run(connection, "LCS hello-a hello-b LEN", b":6\r\n");
        run(connection, "LCS hello-a hello-missing", EMPTY);
        for (line, found, total) in [
            (
                "LCS hello-a hello-b IDX WITHMATCHLEN",
                &[(4, 5, 4), (2, 0, 2)][..],
                6,
            ),
            ("LCS hello-a hello-missing IDX WITHMATCHLEN", &[], 0),
        ] {
            let mut reply = matches(found, true, total);
            reply.splice(..2, *b"%2");
            run(connection, line, &reply);
        }
    });
}
