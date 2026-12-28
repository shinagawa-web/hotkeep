use support::{
    Connection, MISSING, OK, bulk, check, expect_seconds_left, get, on_connection, on_connections,
    run,
};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"*-1\r\n";
const DONE: &[u8] = b"*1\r\n+PONG\r\n";
const NO_DATABASE: &[u8] = b"-ERR DB index is out of range\r\n";
const FIRST: &[u8] = b"-ERR invalid first DB index\r\n";
const SECOND: &[u8] = b"-ERR invalid second DB index\r\n";
const COUNT: &[u8] = b"-ERR wrong number of arguments for 'swapdb' command\r\n";

fn select(connection: &mut Connection, database: usize) {
    run(connection, &format!("SELECT {database}"), OK);
}

fn ping_in_transaction(connection: &mut Connection, reply: &[u8]) {
    run(connection, "MULTI", OK);
    run(connection, "PING", QUEUED);
    run(connection, "EXEC", reply);
}

#[test]
fn swap_two_databases() {
    on_connections(3, |connections| {
        let [first, second, third] = connections else {
            unreachable!()
        };
        select(first, 1);
        select(second, 2);
        run(first, "SET name one", OK);
        run(first, "SET first value EX 5000", OK);
        run(second, "SET name two", OK);
        run(third, "SWAPDB 1 2", OK);
        get(first, b"name", &bulk(b"two"));
        get(first, b"first", MISSING);
        run(first, "DBSIZE", b":1\r\n");
        get(second, b"name", &bulk(b"one"));
        expect_seconds_left(second, "first", 5000);
        run(second, "DBSIZE", b":2\r\n");
        run(second, "swapdb 2 1", OK);
        get(first, b"name", &bulk(b"one"));
        expect_seconds_left(first, "first", 5000);
        get(second, b"name", &bulk(b"two"));
    });
}

#[test]
fn swap_with_an_empty_database_and_with_itself() {
    check(&[
        ("SELECT 3", OK),
        ("SET name three", OK),
        ("SWAPDB 3 3", OK),
        ("GET name", b"$5\r\nthree\r\n"),
        ("SWAPDB 3 4", OK),
        ("DBSIZE", b":0\r\n"),
        ("SET name new", OK),
        ("SELECT 4", OK),
        ("GET name", b"$5\r\nthree\r\n"),
        ("SELECT 3", OK),
        ("GET name", b"$3\r\nnew\r\n"),
    ]);
}

#[test]
fn swap_errors() {
    on_connection(|connection| {
        select(connection, 5);
        run(connection, "SET name five", OK);
        for (line, error) in [
            ("SWAPDB 5 16", NO_DATABASE),
            ("SWAPDB 16 5", NO_DATABASE),
            ("SWAPDB 16 16", NO_DATABASE),
            ("SWAPDB -1 5", NO_DATABASE),
            ("SWAPDB 5 -1", NO_DATABASE),
            ("SWAPDB word 5", FIRST),
            ("SWAPDB 5 word", SECOND),
            ("SWAPDB word word", FIRST),
            ("SWAPDB word 16", FIRST),
            ("SWAPDB 16 word", SECOND),
            ("SWAPDB 05 5", FIRST),
            ("SWAPDB 2147483648 5", FIRST),
            ("SWAPDB 5 2147483648", SECOND),
            ("SWAPDB 9223372036854775808 5", FIRST),
            ("SWAPDB", COUNT),
            ("SWAPDB 5", COUNT),
            ("SWAPDB 5 6 7", COUNT),
        ] {
            run(connection, line, error);
            get(connection, b"name", &bulk(b"five"));
        }
    });
}

#[test]
fn swap_inside_a_transaction() {
    on_connection(|connection| {
        select(connection, 6);
        run(connection, "SET name six", OK);
        run(connection, "MULTI", OK);
        for line in [
            "SWAPDB 6 7",
            "GET name",
            "SELECT 7",
            "GET name",
            "SWAPDB 7 16",
        ] {
            run(connection, line, QUEUED);
        }
        let replies = [b"*5\r\n", OK, MISSING, OK, b"$3\r\nsix\r\n", NO_DATABASE];
        run(connection, "EXEC", &replies.concat());
        get(connection, b"name", &bulk(b"six"));
    });
}

#[test]
fn watched_keys_and_swap() {
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        select(first, 8);
        run(first, "SET name eight", OK);
        for (key, line, reply) in [
            ("name", "SWAPDB 8 8", DONE),
            ("name", "SWAPDB 10 11", DONE),
            ("missing", "SWAPDB 8 9", DONE),
            ("name", "SWAPDB 8 9", ABORTED),
            ("name", "SWAPDB 9 8", ABORTED),
            ("name", "SWAPDB 8 9", ABORTED),
        ] {
            run(first, &format!("WATCH {key}"), OK);
            run(second, line, OK);
            ping_in_transaction(first, reply);
        }
    });
}

#[test]
fn a_watched_key_swapped_for_the_same_name() {
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        for database in [12, 13] {
            select(first, database);
            run(first, "SET name value", OK);
        }
        run(first, "WATCH name", OK);
        run(second, "SWAPDB 12 13", OK);
        ping_in_transaction(first, ABORTED);
        run(first, "WATCH name", OK);
        select(first, 14);
        run(second, "SWAPDB 13 12", OK);
        ping_in_transaction(first, ABORTED);
    });
}
