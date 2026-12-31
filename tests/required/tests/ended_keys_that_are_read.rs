use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, OwnServer, run, start_server_with};

const NONE: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const TWO: &[u8] = b":2\r\n";
const MISSING: &[u8] = b"$-1\r\n";
const TWO_MISSING: &[u8] = b"*2\r\n$-1\r\n$-1\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const PONG: &[u8] = b"*1\r\n+PONG\r\n";
const STOPPED: &[u8] = b"*-1\r\n";
const NO_KEY: &[u8] = b"-ERR no such key\r\n";

fn start_with_ended() -> (OwnServer, Connection) {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let mut connection = server.connect("");
    run(&mut connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    for key in ["one", "two"] {
        run(&mut connection, &format!("SET {key} value PX 20"), OK);
    }
    sleep(Duration::from_millis(40));
    run(&mut connection, "DBSIZE", TWO);
    (server, connection)
}

fn expect_left(steps: &[(&str, &[u8])], left: &[u8]) {
    let (_server, mut connection) = start_with_ended();
    for (line, reply) in steps {
        println!("{line}");
        run(&mut connection, line, reply);
    }
    run(&mut connection, "DBSIZE", left);
}

#[test]
fn get_removes_an_ended_key() {
    expect_left(&[("GET one", MISSING), ("DEBUG OBJECT one", NO_KEY)], ONE);
}

#[test]
fn mget_removes_ended_keys() {
    expect_left(&[("MGET one two", TWO_MISSING)], NONE);
}

#[test]
fn msetex_with_xx_removes_the_first_ended_key() {
    let line = "MSETEX 2 one 1 two 2 XX";
    expect_left(&[(line, NONE), ("DEBUG OBJECT one", NO_KEY)], ONE);
}

#[test]
fn a_condition_of_exec_removes_an_ended_key() {
    for (condition, reply) in [("NX one", PONG), ("XX one", STOPPED)] {
        let exec = format!("EXEC {condition}");
        expect_left(&[("MULTI", OK), ("PING", QUEUED), (&exec, reply)], ONE);
    }
}
