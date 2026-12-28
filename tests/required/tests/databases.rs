use std::thread::sleep;
use std::time::Duration;
use support::{
    Connection, MISSING, OK, array, bulk, check, exchange, expect_list, expect_seconds_left,
    expect_set, get, hgetall, on_connection, on_connections, request, run, then_disconnect,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const TWO: &[u8] = b":2\r\n";
const NO_DATABASE: &[u8] = b"-ERR DB index is out of range\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const TOO_LARGE: &[u8] =
    b"-ERR value is out of range, value must between -2147483648 and 2147483647\r\n";
const COUNT: &[u8] = b"-ERR wrong number of arguments for 'select' command\r\n";

fn select(connection: &mut Connection, database: usize) {
    run(connection, &format!("SELECT {database}"), OK);
}

fn text(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let end = bulk(b"the-reply");
    connection.send(&[request(&words), request(&[b"PING", b"the-reply"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
    String::from_utf8(reply).unwrap()
}

fn field<'a>(line: &'a str, name: &str) -> &'a str {
    let mut words = line.split_whitespace();
    let value = words.find_map(|word| word.strip_prefix(name)?.strip_prefix('='));
    value.unwrap_or_else(|| panic!("no {name}= in {line:?}"))
}

fn expect_database(connection: &mut Connection, database: usize) {
    let line = text(connection, "CLIENT INFO");
    assert_eq!(field(&line, "db"), database.to_string(), "in {line:?}");
}

#[test]
fn select_each_database() {
    on_connection(|connection| {
        for database in 0..16 {
            select(connection, database);
            get(connection, b"each", MISSING);
            run(connection, &format!("SET each {database}"), OK);
        }
        for database in (0..16).rev() {
            select(connection, database);
            let value = bulk(database.to_string().as_bytes());
            get(connection, b"each", &value);
        }
    });
}

#[test]
fn select_errors_keep_the_database() {
    on_connection(|connection| {
        run(connection, "select 6", OK);
        run(connection, "SET kept value", OK);
        for (line, error) in [
            ("SELECT 16", NO_DATABASE),
            ("SELECT -1", NO_DATABASE),
            ("SELECT 2147483647", NO_DATABASE),
            ("SELECT 2147483648", TOO_LARGE),
            ("SELECT -2147483649", TOO_LARGE),
            ("SELECT 9223372036854775808", NOT_A_NUMBER),
            ("SELECT word", NOT_A_NUMBER),
            ("SELECT ", NOT_A_NUMBER),
            ("SELECT 01", NOT_A_NUMBER),
            ("SELECT +1", NOT_A_NUMBER),
            ("SELECT 1.0", NOT_A_NUMBER),
            ("SELECT", COUNT),
            ("SELECT 1 2", COUNT),
        ] {
            run(connection, line, error);
            get(connection, b"kept", &bulk(b"value"));
            expect_database(connection, 6);
        }
    });
}

#[test]
fn strings_in_two_databases() {
    check(&[
        ("SET string zero", OK),
        ("SELECT 1", OK),
        ("EXISTS string", ZERO),
        ("TYPE string", b"+none\r\n"),
        ("APPEND string one", b":3\r\n"),
        ("SELECT 0", OK),
        ("GET string", b"$4\r\nzero\r\n"),
        ("DEL string", ONE),
        ("SELECT 1", OK),
        ("GET string", b"$3\r\none\r\n"),
    ]);
}

#[test]
fn numbers_in_two_databases() {
    check(&[
        ("INCRBY number 5", b":5\r\n"),
        ("SELECT 1", OK),
        ("INCR number", ONE),
        ("SELECT 0", OK),
        ("INCR number", b":6\r\n"),
    ]);
}

#[test]
fn lists_in_two_databases() {
    on_connection(|connection| {
        run(connection, "RPUSH list a b", TWO);
        select(connection, 2);
        run(connection, "LPOP list", MISSING);
        run(connection, "RPUSH list c", ONE);
        select(connection, 0);
        expect_list(connection, b"list", &["a", "b"]);
        run(connection, "DEL list", ONE);
        select(connection, 2);
        expect_list(connection, b"list", &["c"]);
    });
}

#[test]
fn hashes_in_two_databases() {
    on_connection(|connection| {
        run(connection, "HSET hash a 1 b 2", TWO);
        select(connection, 3);
        run(connection, "HGET hash a", MISSING);
        run(connection, "HSET hash a 3", ONE);
        select(connection, 0);
        hgetall(connection, b"hash", &[("a", "1"), ("b", "2")]);
        run(connection, "DEL hash", ONE);
        select(connection, 3);
        hgetall(connection, b"hash", &[("a", "3")]);
    });
}

#[test]
fn sets_in_two_databases() {
    on_connection(|connection| {
        run(connection, "SADD set a b", TWO);
        select(connection, 4);
        run(connection, "SISMEMBER set a", ZERO);
        run(connection, "SADD set a", ONE);
        select(connection, 0);
        expect_set(connection, b"set", &["a", "b"]);
        run(connection, "DEL set", ONE);
        select(connection, 4);
        expect_set(connection, b"set", &["a"]);
    });
}

#[test]
fn sorted_sets_in_two_databases() {
    on_connection(|connection| {
        run(connection, "ZADD zset 1 a 2 b", TWO);
        select(connection, 5);
        run(connection, "ZSCORE zset a", MISSING);
        run(connection, "ZADD zset 3 a", ONE);
        select(connection, 0);
        run(connection, "ZRANGE zset 0 -1", &array(&["a", "b"]));
        run(connection, "DEL zset", ONE);
        select(connection, 5);
        run(connection, "ZSCORE zset a", &bulk(b"3"));
    });
}

#[test]
fn another_type_in_each_database() {
    check(&[
        ("SET other value", OK),
        ("SELECT 1", OK),
        ("RPUSH other a", ONE),
        ("SELECT 2", OK),
        ("SADD other a", ONE),
        ("TYPE other", b"+set\r\n"),
        ("SELECT 1", OK),
        ("TYPE other", b"+list\r\n"),
        ("SELECT 0", OK),
        ("TYPE other", b"+string\r\n"),
    ]);
}

#[test]
fn the_database_belongs_to_the_connection() {
    on_connections(3, |connections| {
        for (connection, database) in connections.iter_mut().zip([7, 0, 15]) {
            select(connection, database);
        }
        for (connection, value) in connections.iter_mut().zip(["a", "b", "c"]) {
            run(connection, &format!("SET shared {value}"), OK);
        }
        for (connection, value) in connections.iter_mut().zip(["a", "b", "c"]) {
            get(connection, b"shared", &bulk(value.as_bytes()));
        }
        select(&mut connections[1], 7);
        get(&mut connections[1], b"shared", &bulk(b"a"));
        get(&mut connections[2], b"shared", &bulk(b"c"));
    });
}

#[test]
fn a_new_connection_starts_in_0() {
    then_disconnect(|connection| {
        select(connection, 9);
        run(connection, "SET start nine", OK);
    });
    on_connection(|connection| {
        expect_database(connection, 0);
        get(connection, b"start", MISSING);
        select(connection, 9);
        get(connection, b"start", &bulk(b"nine"));
    });
}

#[test]
fn reset_goes_back_to_0() {
    on_connection(|connection| {
        run(connection, "SET again zero", OK);
        select(connection, 8);
        run(connection, "SET again eight", OK);
        run(connection, "RESET", b"+RESET\r\n");
        expect_database(connection, 0);
        get(connection, b"again", &bulk(b"zero"));
        select(connection, 8);
        run(connection, "MULTI", OK);
        run(connection, "SELECT 9", b"+QUEUED\r\n");
        run(connection, "RESET", b"+RESET\r\n");
        expect_database(connection, 0);
    });
}

#[test]
fn hello_keeps_the_database() {
    on_connection(|connection| {
        select(connection, 2);
        text(connection, "HELLO 3");
        expect_database(connection, 2);
        text(connection, "HELLO 2");
        expect_database(connection, 2);
    });
}

#[test]
fn select_in_a_pipeline() {
    on_connection(|connection| {
        let lines: [&[&[u8]]; 6] = [
            &[b"SELECT", b"10"],
            &[b"SET", b"sent", b"ten"],
            &[b"SELECT", b"11"],
            &[b"GET", b"sent"],
            &[b"SELECT", b"10"],
            &[b"GET", b"sent"],
        ];
        let replies = [OK, OK, OK, MISSING, OK, b"$3\r\nten\r\n"];
        exchange(connection, &lines.map(request).concat(), &replies.concat());
    });
}

#[test]
fn client_info_and_client_list() {
    on_connections(2, |connections| {
        for database in [12, 0, 15] {
            select(&mut connections[0], database);
            expect_database(&mut connections[0], database);
            expect_database(&mut connections[1], 0);
            let line = text(&mut connections[0], "CLIENT INFO");
            let start = format!("id={} ", field(&line, "id"));
            let list = text(&mut connections[1], "CLIENT LIST");
            let line = list.lines().find(|line| line.starts_with(&start));
            assert_eq!(field(line.unwrap(), "db"), database.to_string());
        }
    });
}

#[test]
fn config_get_databases() {
    check(&[
        (
            "CONFIG GET databases",
            b"*2\r\n$9\r\ndatabases\r\n$2\r\n16\r\n",
        ),
        ("SELECT 3", OK),
        (
            "CONFIG GET databases",
            b"*2\r\n$9\r\ndatabases\r\n$2\r\n16\r\n",
        ),
    ]);
}

#[test]
fn time_to_live_in_two_databases() {
    on_connection(|connection| {
        run(connection, "SET timed zero", OK);
        select(connection, 3);
        run(connection, "SET timed three EX 5000", OK);
        select(connection, 4);
        run(connection, "SET timed four EX 9000", OK);
        select(connection, 0);
        run(connection, "TTL timed", b":-1\r\n");
        select(connection, 3);
        expect_seconds_left(connection, "timed", 5000);
        run(connection, "PERSIST timed", ONE);
        select(connection, 4);
        expect_seconds_left(connection, "timed", 9000);
    });
}

#[test]
fn a_key_expires_in_its_database_only() {
    on_connection(|connection| {
        run(connection, "SET ends zero", OK);
        select(connection, 5);
        run(connection, "SET ends five PX 1", OK);
        sleep(Duration::from_millis(20));
        get(connection, b"ends", MISSING);
        run(connection, "SET ends again", OK);
        run(connection, "EXPIREAT ends 1", ONE);
        run(connection, "EXISTS ends", ZERO);
        select(connection, 0);
        get(connection, b"ends", &bulk(b"zero"));
    });
}
