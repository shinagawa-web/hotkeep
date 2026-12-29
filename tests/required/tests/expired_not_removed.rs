use std::thread::sleep;
use std::time::Duration;
use support::{Connection, MISSING, OK, OwnServer, bulk, run, start_server_with};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const RUN: &[u8] = b"*1\r\n+PONG\r\n";
const ONE: &[u8] = b":1\r\n";
const TWO: &[u8] = b":2\r\n";
const THREE: &[u8] = b":3\r\n";
const ONLY_LIVE: &[u8] = b"*2\r\n$1\r\n0\r\n*1\r\n$4\r\nlive\r\n";
const NOTHING: &[u8] = b"*2\r\n$1\r\n0\r\n*0\r\n";

fn start() -> (OwnServer, Connection) {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let mut connection = server.connect("");
    run(&mut connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    (server, connection)
}

fn set_expired(connection: &mut Connection, keys: &[&str]) {
    for key in keys {
        run(connection, &format!("SET {key} value PX 1"), OK);
    }
    sleep(Duration::from_millis(5));
}

fn expect_left(steps: &[(&str, &[u8])], left: &[u8]) {
    let (_server, mut connection) = start();
    run(&mut connection, "SET live value", OK);
    set_expired(&mut connection, &["old:1", "old:2"]);
    run(&mut connection, "DBSIZE", THREE);
    for (line, reply) in steps {
        println!("{line}");
        run(&mut connection, line, reply);
    }
    run(&mut connection, "DBSIZE", left);
}

fn expect_run_after_swap(expired_in: &[usize], watched_in: usize) {
    let (_server, mut connection) = start();
    for database in expired_in {
        run(&mut connection, &format!("SELECT {database}"), OK);
        set_expired(&mut connection, &["x"]);
    }
    run(&mut connection, &format!("SELECT {watched_in}"), OK);
    run(&mut connection, "WATCH x", OK);
    run(&mut connection, "SWAPDB 0 1", OK);
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "PING", QUEUED);
    run(&mut connection, "EXEC", RUN);
}

#[test]
fn scan_removes_expired_keys() {
    expect_left(&[("SCAN 0", ONLY_LIVE)], ONE);
}

#[test]
fn scan_with_a_pattern_removes_expired_keys_that_match() {
    expect_left(&[("SCAN 0 MATCH old:1", NOTHING)], TWO);
}

#[test]
fn scan_with_a_type_removes_expired_keys_of_the_type() {
    expect_left(&[("SCAN 0 TYPE string", ONLY_LIVE)], ONE);
}

#[test]
fn keys_and_scan_remove_expired_keys() {
    let live = b"*1\r\n$4\r\nlive\r\n";
    expect_left(&[("KEYS *", live), ("SCAN 0", ONLY_LIVE)], ONE);
}

#[test]
fn reading_removes_expired_keys() {
    expect_left(&[("GET old:1", MISSING)], TWO);
    expect_left(&[("EXISTS old:1 old:2", b":0\r\n")], ONE);
    expect_left(&[("TTL old:1", b":-2\r\n")], TWO);
}

#[test]
fn randomkey_gives_no_expired_key() {
    let (_server, mut connection) = start();
    run(&mut connection, "SET live value", OK);
    let keys: Vec<_> = (0..100).map(|number| format!("old:{number}")).collect();
    let keys: Vec<_> = keys.iter().map(String::as_str).collect();
    set_expired(&mut connection, &keys);
    for _ in 0..10 {
        run(&mut connection, "RANDOMKEY", &bulk(b"live"));
    }
}

#[test]
fn an_expired_key_swapped_in_is_no_change() {
    expect_run_after_swap(&[0], 1);
}

#[test]
fn an_expired_key_swapped_in_from_database_1_is_no_change() {
    expect_run_after_swap(&[1], 0);
}

#[test]
fn an_expired_key_swapped_for_an_expired_key_is_no_change() {
    expect_run_after_swap(&[0, 1], 1);
}
