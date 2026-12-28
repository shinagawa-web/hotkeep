use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use support::{
    Connection, MISSING, OK, bulk, check, expect_seconds_left, on_connection, on_connections,
    request, run,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const VALUE: &[u8] = b"$5\r\nvalue\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const TIME: &[u8] = b"-ERR invalid expire time in 'set' command\r\n";
const PATIENCE: Duration = Duration::from_secs(5);
const QUEUED: &[u8] = b"+QUEUED\r\n";
const RUN: &[u8] = b"*1\r\n+PONG\r\n";
const NOT_RUN: &[u8] = b"*-1\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";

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

fn in_the_future(time: Duration) -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap() + time
}

#[test]
fn time_in_the_future() {
    let end = in_the_future(Duration::from_secs(5000));
    on_connection(|connection| {
        for option in [
            format!("EXAT {}", end.as_secs()),
            format!("PXAT {}", end.as_millis()),
            format!("exat {}", end.as_secs()),
            format!("pxAt {}", end.as_millis()),
            format!("EXAT 1 EXAT {}", end.as_secs()),
            format!("PXAT 1 PXAT {}", end.as_millis()),
        ] {
            println!("{option}");
            for start in ["EXAT 1", "KEEPTTL", "EX 9000"] {
                run(connection, &format!("SET future old {start}"), OK);
                run(connection, &format!("SET future value {option}"), OK);
                expect_seconds_left(connection, "future", 5000);
                run(connection, "GET future", VALUE);
            }
        }
    });
}

#[test]
fn key_ends_at_the_time() {
    on_connection(|connection| {
        let end = in_the_future(Duration::from_millis(30)).as_millis();
        run(connection, &format!("SET ends value PXAT {end}"), OK);
        let deadline = Instant::now() + PATIENCE;
        loop {
            connection.send(&request(&[b"EXISTS", b"ends"]));
            if connection.receive_exactly(ZERO.len()) == ZERO {
                break;
            }
            assert!(Instant::now() < deadline, "the key does not expire");
            sleep(Duration::from_millis(1));
        }
        assert!(in_the_future(Duration::ZERO).as_millis() >= end);
        run(connection, "GET ends", MISSING);
    });
}

#[test]
fn time_in_the_past() {
    on_connection(|connection| {
        for option in ["EXAT 1", "PXAT 1", "EXAT 1000000000", "PXAT 1000000000000"] {
            println!("{option}");
            run(connection, &format!("SET past value {option}"), OK);
            run(connection, "EXISTS past", ZERO);
            run(connection, "SET past value", OK);
            run(connection, &format!("SET past other {option}"), OK);
            run(connection, "GET past", MISSING);
        }
    });
}

#[test]
fn with_conditions_and_get() {
    let end = in_the_future(Duration::from_secs(5000)).as_secs();
    on_connection(|connection| {
        for (line, reply) in [
            ("SET mixed value XX EXAT END", MISSING),
            ("EXISTS mixed", ZERO),
            ("SET mixed value EXAT END NX", OK),
            ("SET mixed other NX EXAT 1", MISSING),
            ("GET mixed", VALUE),
        ] {
            run(connection, &line.replace("END", &end.to_string()), reply);
        }
        expect_seconds_left(connection, "mixed", 5000);
        run(connection, "SET mixed value XX", OK);
        run(
            connection,
            &format!("SET mixed other GET EXAT {end}"),
            VALUE,
        );
        expect_seconds_left(connection, "mixed", 5000);
        run(connection, "SET mixed value EXAT 1 GET", &bulk(b"other"));
        run(connection, "SET mixed value PXAT 1 GET", MISSING);
        run(connection, "EXISTS mixed", ZERO);
    });
}

#[test]
fn over_other_types() {
    let end = in_the_future(Duration::from_secs(5000)).as_secs();
    on_connection(|connection| {
        run(connection, "RPUSH type value", ONE);
        run(connection, "SET type value GET EXAT 1", WRONG_TYPE);
        run(connection, "TYPE type", b"+list\r\n");
        run(connection, &format!("SET type value EXAT {end}"), OK);
        run(connection, "GET type", VALUE);
        expect_seconds_left(connection, "type", 5000);
    });
}

#[test]
fn wrong_times() {
    on_connection(|connection| {
        run(connection, "SET wrong value", OK);
        for (options, error) in [
            ("EXAT", SYNTAX),
            ("PXAT", SYNTAX),
            ("NX EXAT", SYNTAX),
            ("EXAT 99 PXAT 99", SYNTAX),
            ("EX 99 EXAT 99", SYNTAX),
            ("PXAT 99 PX 99", SYNTAX),
            ("EXAT 99 KEEPTTL", SYNTAX),
            ("KEEPTTL PXAT 99", SYNTAX),
            ("EXAT x OTHER", SYNTAX),
            ("EXAT 0 OTHER", SYNTAX),
            ("EXAT x", NOT_A_NUMBER),
            ("PXAT 1.5", NOT_A_NUMBER),
            ("EXAT ", NOT_A_NUMBER),
            ("EXAT 9223372036854775808", NOT_A_NUMBER),
            ("EXAT 0", TIME),
            ("EXAT -1", TIME),
            ("PXAT 0", TIME),
            ("PXAT -1", TIME),
            ("EXAT 9223372036854775807", TIME),
            ("EXAT 9223372036854776", TIME),
            ("NX EXAT 0", TIME),
        ] {
            println!("{options}");
            run(connection, &format!("SET wrong other {options}"), error);
        }
        run(connection, "GET wrong", VALUE);
        run(connection, "SET wrong-missing value XX EXAT 0", TIME);
        run(connection, "RPUSH wrong-list value", ONE);
        run(connection, "SET wrong-list value GET EXAT 0", TIME);
    });
}

#[test]
fn largest_times() {
    on_connection(|connection| {
        for option in ["EXAT 9223372036854775", "PXAT 9223372036854775807"] {
            run(connection, &format!("SET largest value {option}"), OK);
            run(connection, "GET largest", VALUE);
        }
    });
}

#[test]
fn in_a_transaction() {
    let end = in_the_future(Duration::from_secs(5000)).as_secs();
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        run(connection, &format!("SET multi value EXAT {end}"), QUEUED);
        run(connection, "SET multi-past value PXAT 1", QUEUED);
        run(connection, "SET multi value EXAT 0", QUEUED);
        run(connection, "EXISTS multi multi-past", QUEUED);
        let replies = [b"*4\r\n", OK, OK, TIME, ONE].concat();
        run(connection, "EXEC", &replies);
        expect_seconds_left(connection, "multi", 5000);
    });
}

#[test]
fn what_watch_sees() {
    let end = in_the_future(Duration::from_secs(5000)).as_secs();
    let same = format!("SET watched value EXAT {end}");
    check(&[("SET watched value", OK)]);
    check_watched(&[
        ("watched", &same, OK, true),
        ("watched", "SET watched value NX EXAT 1", MISSING, false),
        ("watched", "SET watched value EXAT 0", TIME, false),
        ("watched", "SET watched value EXAT 1", OK, true),
        ("watched", "SET watched value XX EXAT 1", MISSING, false),
    ]);
}

#[test]
fn after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        run(connection, "SET hello value EXAT 1 GET", b"_\r\n");
        run(connection, "SET hello value XX PXAT 1", b"_\r\n");
        run(connection, "SET hello value PXAT 1", OK);
    });
}
