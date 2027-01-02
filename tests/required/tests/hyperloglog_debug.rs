use support::{Connection, bulk, connect, exchange, on_connection, request, run, set};

const OK: &[u8] = b"+OK\r\n";
const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const SPARSE: &[u8] = b"+sparse\r\n";
const DENSE: &[u8] = b"+dense\r\n";
const DAMAGED: &[u8] = b"-INVALIDOBJ Corrupted HLL object detected\r\n";
const START: &[u8] = b"HYLL\x01\0\0\0\0\0\0\0\0\0\0\x80";
const REGISTERS: usize = 16384;
const DENSE_LENGTH: &[u8] = b":12304\r\n";

fn debug(connection: &mut Connection, words: &str, reply: &[u8]) {
    run(connection, &format!("PFDEBUG {words}"), reply);
}

#[test]
fn the_form_of_a_key_is_shown_and_changed() {
    on_connection(|connection| {
        run(connection, "PFADD debug-form a", ONE);
        debug(connection, "ENCODING debug-form", SPARSE);
        debug(connection, "encoding debug-form", SPARSE);
        debug(connection, "TODENSE debug-form", ONE);
        debug(connection, "ENCODING debug-form", DENSE);
        debug(connection, "TODENSE debug-form", ZERO);
        run(connection, "STRLEN debug-form", DENSE_LENGTH);
        run(connection, "PFCOUNT debug-form", ONE);
        run(connection, "PFADD debug-form a", ZERO);
        run(connection, "PFADD debug-form b", ONE);
        run(connection, "PFCOUNT debug-form", b":2\r\n");
    });
}

#[test]
fn the_runs_of_a_key_are_listed() {
    on_connection(|connection| {
        run(connection, "PFADD debug-runs", ONE);
        debug(connection, "DECODE debug-runs", &bulk(b"Z:16384"));
        run(connection, "PFADD debug-runs a", ONE);
        debug(
            connection,
            "DECODE debug-runs",
            &bulk(b"Z:12711 v:2,1 Z:3672"),
        );
        let runs = [START, b"\x3f\x00\xff\x7f\xba"].concat();
        set(connection, b"debug-short", &runs);
        debug(
            connection,
            "DECODE debug-short",
            &bulk(b"z:64 z:1 v:32,4 Z:16315"),
        );
        debug(connection, "TODENSE debug-runs", ONE);
        let error = b"-ERR HLL encoding is not sparse\r\n";
        debug(connection, "DECODE debug-runs", error);
    });
}

#[test]
fn all_registers_are_listed_and_the_key_becomes_dense() {
    on_connection(|connection| {
        let runs = [START, b"\x01\x89\x7f\xfb"].concat();
        set(connection, b"debug-registers", &runs);
        let mut reply = format!("*{REGISTERS}\r\n").into_bytes();
        for register in 0..REGISTERS {
            let rank = if (2..4).contains(&register) { 3 } else { 0 };
            reply.extend(format!(":{rank}\r\n").bytes());
        }
        for _ in 0..2 {
            debug(connection, "GETREG debug-registers", &reply);
            debug(connection, "ENCODING debug-registers", DENSE);
        }
    });
}

#[test]
fn damaged_values_are_found() {
    on_connection(|connection| {
        let cut = [START, b"\x3f\x3f\x3f\x3e\x7f"].concat();
        set(connection, b"debug-cut", &cut);
        for name in ["TODENSE", "DECODE", "GETREG"] {
            debug(connection, &format!("{name} debug-cut"), DAMAGED);
        }
        debug(connection, "ENCODING debug-cut", SPARSE);
        let long = [START, b"\x7f\xff\x00"].concat();
        set(connection, b"debug-long", &long);
        debug(connection, "TODENSE debug-long", DAMAGED);
    });
}

#[test]
fn wrong_requests_get_errors() {
    on_connection(|connection| {
        let missing = b"-ERR The specified key does not exist\r\n";
        debug(connection, "ENCODING debug-none", missing);
        debug(connection, "NOTHING debug-none", missing);
        run(connection, "SET debug-text text", OK);
        let not_valid = b"-WRONGTYPE Key is not a valid HyperLogLog string value.\r\n";
        debug(connection, "ENCODING debug-text", not_valid);
        run(connection, "RPUSH debug-list a", ONE);
        let other = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
        debug(connection, "ENCODING debug-list", other);
        run(connection, "PFADD debug-known a", ONE);
        let unknown = b"-ERR Unknown PFDEBUG subcommand 'Nothing'\r\n";
        debug(connection, "Nothing debug-known", unknown);
        let count = b"-ERR wrong number of arguments for 'pfdebug' command\r\n";
        debug(connection, "ENCODING", count);
        debug(connection, "ENCODING debug-known more", count);
    });
}

#[test]
fn the_commands_are_described() {
    on_connection(|connection| {
        run(
            connection,
            "COMMAND GETKEYS PFDEBUG ENCODING debug-key",
            b"*1\r\n$9\r\ndebug-key\r\n",
        );
        for (name, start) in [
            (
                "pfdebug",
                "*1\r\n*10\r\n$7\r\npfdebug\r\n:3\r\n*3\r\n+write\r\n+denyoom\r\n+admin\r\n\
                :2\r\n:2\r\n:1\r\n*5\r\n+@write\r\n+@hyperloglog\r\n+@admin\r\n+@slow\r\n\
                +@dangerous\r\n",
            ),
            (
                "pfselftest",
                "*1\r\n*10\r\n$10\r\npfselftest\r\n:1\r\n*1\r\n+admin\r\n\
                :0\r\n:0\r\n:0\r\n*4\r\n+@hyperloglog\r\n+@admin\r\n+@slow\r\n+@dangerous\r\n",
            ),
        ] {
            let connection = &mut connect(name);
            connection.send(&request(&[b"COMMAND", b"INFO", name.as_bytes()]));
            let found = connection.receive_exactly(start.len());
            assert_eq!(String::from_utf8_lossy(&found), start);
        }
    });
}

#[test]
fn the_server_tests_itself() {
    on_connection(|connection| {
        connection.send(b"PFSELFTEST\r\n");
        let limit = std::time::Duration::from_secs(60);
        connection.expect_reply_within(OK, limit);
        exchange(connection, b"PING\r\n", b"+PONG\r\n");
    });
}
