use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, OwnServer, bulk, request, run, start_server_with};

const NONE: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const MISSING: &[u8] = b"$-1\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const PONGS: &[u8] = b"*1\r\n+PONG\r\n";

fn start() -> (OwnServer, Connection) {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let mut connection = server.connect("");
    run(&mut connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    (server, connection)
}

fn add_ended(connection: &mut Connection) {
    run(connection, "RPUSH ended value", ONE);
    run(connection, "PEXPIRE ended 20", ONE);
    sleep(Duration::from_millis(40));
}

fn check_unchanged(connection: &mut Connection) {
    run(connection, "MULTI", OK);
    run(connection, "PING", QUEUED);
    run(connection, "EXEC", PONGS);
}

fn count_expired(connection: &mut Connection) -> String {
    connection.send(&request(&[b"INFO", b"stats"]));
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&length[1..]).unwrap().trim_end();
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    let text = String::from_utf8(text).unwrap();
    let mut lines = text.lines();
    let count = lines.find_map(|line| line.strip_prefix("expired_keys:"));
    count.expect("expired_keys").into()
}

#[test]
fn a_watch_leaves_an_ended_key() {
    let (_server, mut connection) = start();
    add_ended(&mut connection);
    run(&mut connection, "WATCH ended", OK);
    run(&mut connection, "DBSIZE", ONE);
    run(&mut connection, "UNWATCH", OK);
    run(&mut connection, "DBSIZE", ONE);
    assert_eq!(count_expired(&mut connection), "0");
}

#[test]
fn a_watched_ended_key_that_is_removed_is_no_change() {
    let (_server, mut connection) = start();
    add_ended(&mut connection);
    run(&mut connection, "WATCH ended", OK);
    run(&mut connection, "DBSIZE", ONE);
    run(&mut connection, "GET ended", MISSING);
    run(&mut connection, "DBSIZE", NONE);
    check_unchanged(&mut connection);
    run(&mut connection, "HSET hash field value", ONE);
    run(
        &mut connection,
        "HPEXPIRE hash 20 FIELDS 1 field",
        b"*1\r\n:1\r\n",
    );
    sleep(Duration::from_millis(40));
    run(&mut connection, "WATCH hash", OK);
    run(&mut connection, "HGET hash field", MISSING);
    check_unchanged(&mut connection);
}

#[test]
fn a_move_from_a_missing_list_leaves_an_ended_target() {
    let (_server, mut connection) = start();
    add_ended(&mut connection);
    run(&mut connection, "LMOVE missing ended LEFT LEFT", MISSING);
    run(&mut connection, "RPOPLPUSH missing ended", MISSING);
    run(
        &mut connection,
        "RENAME missing ended",
        b"-ERR no such key\r\n",
    );
    run(&mut connection, "COPY missing ended", NONE);
    run(&mut connection, "DBSIZE", ONE);
    run(&mut connection, "SET text value", OK);
    run(&mut connection, "GET text", &bulk(b"value"));
}

#[test]
fn an_empty_result_over_an_ended_key_is_no_expired_key() {
    let (_server, mut connection) = start();
    for line in [
        "SINTERSTORE ended missing",
        "SUNIONSTORE ended missing",
        "SDIFFSTORE ended missing",
        "ZRANGESTORE ended missing 0 -1",
        "ZUNIONSTORE ended 1 missing",
        "GEOSEARCHSTORE ended missing FROMLONLAT 1 1 BYRADIUS 1 m",
        "BITOP AND ended missing",
        "SORT missing STORE ended",
    ] {
        add_ended(&mut connection);
        run(&mut connection, line, NONE);
        run(&mut connection, "DBSIZE", NONE);
        assert_eq!(count_expired(&mut connection), "0", "{line}");
    }
}
