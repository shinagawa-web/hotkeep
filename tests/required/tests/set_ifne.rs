use support::{
    Connection, MISSING, OK, bulk, check, expect_seconds_left, on_connection, on_connections,
    request, run,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const NULL: &[u8] = b"_\r\n";
const RUN: &[u8] = b"*1\r\n+PONG\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const TIME: &[u8] = b"-ERR invalid expire time in 'set' command\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const NOT_RUN: &[u8] = b"*-1\r\n";

fn hello_3(connection: &mut Connection) {
    let end = bulk(b"end of hello");
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"end of hello"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
}

fn check_3(steps: &[(&str, &[u8])]) {
    on_connection(|connection| {
        hello_3(connection);
        for (line, reply) in steps {
            println!("{line}");
            run(connection, line, reply);
        }
    });
}

fn expect_changed(line: &str, reply: &[u8], result: &[u8]) {
    on_connections(2, |connections| {
        run(&mut connections[0], "WATCH watched", OK);
        run(&mut connections[1], line, reply);
        run(&mut connections[0], "MULTI", OK);
        run(&mut connections[0], "PING", QUEUED);
        run(&mut connections[0], "EXEC", result);
    });
}

#[test]
fn equal_value() {
    check(&[
        ("SET equal value", OK),
        ("SET equal other IFNE value", MISSING),
        ("GET equal", b"$5\r\nvalue\r\n"),
    ]);
}

#[test]
fn different_value() {
    check(&[
        ("SET different value", OK),
        ("SET different other IFNE third", OK),
        ("GET different", b"$5\r\nother\r\n"),
        ("SET different third IFNE VALUE", OK),
        ("SET different fourth IFNE thir", OK),
        ("SET different fifth IFNE fourths", OK),
        ("GET different", b"$5\r\nfifth\r\n"),
    ]);
}

#[test]
fn missing_key() {
    check(&[
        ("SET missing value IFNE other", OK),
        ("GET missing", b"$5\r\nvalue\r\n"),
    ]);
}

#[test]
fn with_get() {
    check(&[
        ("SET get value", OK),
        ("SET get other IFNE value GET", b"$5\r\nvalue\r\n"),
        ("GET get", b"$5\r\nvalue\r\n"),
        ("SET get other IFNE third GET", b"$5\r\nvalue\r\n"),
        ("GET get", b"$5\r\nother\r\n"),
        ("SET get value GET IFNE other", b"$5\r\nother\r\n"),
        ("SET get value GET IFNE third", b"$5\r\nother\r\n"),
        ("GET get", b"$5\r\nvalue\r\n"),
    ]);
}

#[test]
fn with_get_and_missing_key() {
    check(&[
        ("SET get_missing value IFNE other GET", MISSING),
        ("GET get_missing", b"$5\r\nvalue\r\n"),
    ]);
}

#[test]
fn with_get_in_resp3() {
    check_3(&[
        ("SET get_3 value IFNE other GET", NULL),
        ("SET get_3 other IFNE value", NULL),
        ("SET get_3 other IFNE value GET", b"$5\r\nvalue\r\n"),
    ]);
}

#[test]
fn with_exat() {
    check(&[
        ("SET exat value IFNE other EXAT 99999999999", OK),
        ("EXPIRETIME exat", b":99999999999\r\n"),
        ("SET exat third EXAT 99999999998 IFNE value", MISSING),
        ("EXPIRETIME exat", b":99999999999\r\n"),
        ("SET exat third EXAT 99999999998 IFNE other", OK),
        ("EXPIRETIME exat", b":99999999998\r\n"),
    ]);
}

#[test]
fn with_pxat() {
    check(&[
        ("SET pxat value IFNE other PXAT 99999999999001", OK),
        ("PEXPIRETIME pxat", b":99999999999001\r\n"),
        ("SET pxat third PXAT 99999999998001 IFNE other", OK),
        ("PEXPIRETIME pxat", b":99999999998001\r\n"),
    ]);
}

#[test]
fn with_keepttl() {
    check(&[
        ("SET keep value EXAT 99999999999", OK),
        ("SET keep other IFNE third KEEPTTL", OK),
        ("EXPIRETIME keep", b":99999999999\r\n"),
        ("SET keep value KEEPTTL IFNE third", OK),
        ("EXPIRETIME keep", b":99999999999\r\n"),
        ("SET keep third IFNE value KEEPTTL", MISSING),
        ("GET keep", b"$5\r\nvalue\r\n"),
    ]);
}

#[test]
fn time_is_removed_only_when_set() {
    check(&[
        ("SET removed value EXAT 99999999999", OK),
        ("SET removed other IFNE value", MISSING),
        ("EXPIRETIME removed", b":99999999999\r\n"),
        ("SET removed other IFNE third", OK),
        ("EXPIRETIME removed", b":-1\r\n"),
    ]);
}

#[test]
fn time_in_the_past() {
    check(&[
        ("SET past value", OK),
        ("SET past other IFNE value EXAT 1", MISSING),
        ("GET past", b"$5\r\nvalue\r\n"),
        ("SET past other IFNE third EXAT 1", OK),
        ("EXISTS past", ZERO),
    ]);
}

#[test]
fn wrong_times() {
    check(&[
        ("SET times value", OK),
        ("SET times other IFNE third EX 0", TIME),
        ("SET times other IFNE third PX -1", TIME),
        ("SET times other EX 0 IFNE value", TIME),
        ("SET times other IFNE third EX soon", NOT_A_NUMBER),
        ("GET times", b"$5\r\nvalue\r\n"),
    ]);
}

#[test]
fn with_nx() {
    check(&[
        ("SET nx value", OK),
        ("SET nx other IFNE third NX", SYNTAX),
        ("SET nx other NX IFNE third", SYNTAX),
        ("SET nx_missing other IFNE third NX", SYNTAX),
        ("GET nx", b"$5\r\nvalue\r\n"),
        ("SET nx other IFNE third", OK),
    ]);
}

#[test]
fn with_xx() {
    check(&[
        ("SET xx value", OK),
        ("SET xx other IFNE third XX", SYNTAX),
        ("SET xx other XX IFNE third", SYNTAX),
        ("GET xx", b"$5\r\nvalue\r\n"),
        ("SET xx other IFNE third", OK),
    ]);
}

#[test]
fn with_ifeq() {
    check(&[
        ("SET ifeq value", OK),
        ("SET ifeq other IFNE third IFEQ value", SYNTAX),
        ("SET ifeq other IFEQ value IFNE third", SYNTAX),
        ("GET ifeq", b"$5\r\nvalue\r\n"),
        ("SET ifeq other IFNE third", OK),
    ]);
}

#[test]
fn written_twice() {
    check(&[
        ("SET twice value", OK),
        ("SET twice other IFNE third IFNE third", SYNTAX),
        ("SET twice other IFNE third IFNE fourth", SYNTAX),
        ("GET twice", b"$5\r\nvalue\r\n"),
        ("SET twice other IFNE third", OK),
    ]);
}

#[test]
fn small_letters() {
    check(&[
        ("SET small value", OK),
        ("set small other ifne value", MISSING),
        ("set small other ifne third get", b"$5\r\nvalue\r\n"),
        ("set small third IfNe value exat 99999999999", OK),
        ("EXPIRETIME small", b":99999999999\r\n"),
        ("GET small", b"$5\r\nthird\r\n"),
    ]);
}

#[test]
fn key_of_another_type() {
    check(&[
        ("RPUSH list a", ONE),
        ("SET list value IFNE other", WRONG_TYPE),
        ("SET list value IFNE other GET", WRONG_TYPE),
        ("TYPE list", b"+list\r\n"),
    ]);
}

#[test]
fn missing_value() {
    check(&[
        ("SET no_value value", OK),
        ("SET no_value other IFNE", SYNTAX),
        ("SET no_value other GET IFNE", SYNTAX),
        ("SET no_value other IFNE EXAT 99999999999", SYNTAX),
        ("GET no_value", b"$5\r\nvalue\r\n"),
        ("SET no_value other IFNE IFNE", OK),
        ("GET no_value", b"$5\r\nother\r\n"),
    ]);
}

#[test]
fn option_names_as_values() {
    check(&[
        ("SET names IFNE IFNE GET", OK),
        ("SET names value IFNE IFNE", MISSING),
        ("SET names NX IFNE XX", OK),
        ("GET names", b"$2\r\nNX\r\n"),
    ]);
}

#[test]
fn numbers_are_compared_as_bytes() {
    check(&[
        ("SET number 12", OK),
        ("SET number 13 IFNE 12", MISSING),
        ("SET number 13 IFNE 012", OK),
        ("INCR number", b":14\r\n"),
        ("SET number 15 IFNE 14", MISSING),
    ]);
}

#[test]
fn empty_values() {
    check(&[
        ("SET empty ", OK),
        ("SET empty value IFNE ", MISSING),
        ("GET empty", b"$0\r\n\r\n"),
        ("SET empty value IFNE other", OK),
        ("SET empty  IFNE ", OK),
        ("GET empty", b"$0\r\n\r\n"),
    ]);
}

#[test]
fn with_ex() {
    on_connection(|connection| {
        run(connection, "SET ex value IFNE other EX 20000", OK);
        expect_seconds_left(connection, "ex", 20000);
        run(connection, "SET ex other EX 50000 IFNE value", MISSING);
        expect_seconds_left(connection, "ex", 20000);
        run(connection, "SET ex other EX 50000 IFNE third", OK);
        expect_seconds_left(connection, "ex", 50000);
    });
}

#[test]
fn with_px() {
    on_connection(|connection| {
        run(connection, "SET px value IFNE other PX 20000000", OK);
        expect_seconds_left(connection, "px", 20000);
        run(connection, "SET px other PX 50000000 IFNE value", MISSING);
        expect_seconds_left(connection, "px", 20000);
        run(connection, "SET px other PX 50000000 IFNE third", OK);
        expect_seconds_left(connection, "px", 50000);
    });
}

#[test]
fn watched_keys() {
    check(&[("SET watched value", OK)]);
    expect_changed("SET watched other IFNE value", MISSING, RUN);
    expect_changed("SET watched other IFNE third", OK, NOT_RUN);
}

#[test]
fn in_a_transaction() {
    check(&[
        ("SET queued value", OK),
        ("MULTI", OK),
        ("SET queued other IFNE value", QUEUED),
        ("SET queued other IFNE third", QUEUED),
        ("GET queued", QUEUED),
        ("EXEC", b"*3\r\n$-1\r\n+OK\r\n$5\r\nother\r\n"),
    ]);
}
