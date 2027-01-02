use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, run, start_server};

const PATIENCE: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);
const PENDING: &[u8] = b"+OK\r\n-ERR SYNC and PSYNC are invalid with pending output\r\n";

// Valkey sends empty lines while the copy is not ready.
fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim().to_string()
}

fn read_copy(connection: &mut Connection) -> Vec<u8> {
    let line = read_line(connection);
    let length = line.strip_prefix('$').unwrap().parse().unwrap();
    let copy = connection.receive_exactly(length);
    assert!(copy.starts_with(b"VALKEY0"), "{}", copy.escape_ascii());
    copy.to_vec()
}

fn read_change(connection: &mut Connection) -> String {
    loop {
        let count = read_line(connection)[1..].parse().unwrap();
        let mut words = Vec::new();
        for _ in 0..count {
            read_line(connection);
            words.push(read_line(connection));
        }
        words[0].make_ascii_uppercase();
        if words[0] != "PING" {
            return words.join(" ");
        }
    }
}

fn expect_changes(connection: &mut Connection, expected: &[&str]) {
    for change in expected {
        assert_eq!(read_change(connection), *change);
    }
}

fn wait_for_info(server: &OwnServer, text: &str) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let mut connection = server.connect("info: ");
        connection.send(b"INFO replication\r\n");
        let length = read_line(&mut connection)[1..].parse().unwrap();
        let info = connection.receive_exactly(length).to_vec();
        let info = String::from_utf8(info).unwrap();
        if info.contains(text) {
            return;
        }
        assert!(Instant::now() < deadline, "no {text} in {info}");
        sleep(PAUSE);
    }
}

#[test]
fn sync_sends_the_copy_and_then_the_writes() {
    let server = start_server();
    let mut client = server.connect("client: ");
    run(&mut client, "SET sync:before old", OK);
    let mut replica = server.connect("replica: ");
    replica.send(b"SYNC\r\n");
    let copy = read_copy(&mut replica);
    assert!(copy.windows(11).any(|part| part == b"sync:before"));
    run(&mut client, "SET sync:after new", OK);
    run(&mut client, "SELECT 2", OK);
    run(&mut client, "SET sync:other 1", OK);
    let expected = [
        "SELECT 0",
        "SET sync:after new",
        "SELECT 2",
        "SET sync:other 1",
    ];
    expect_changes(&mut replica, &expected);
}

#[test]
fn each_copy_is_followed_by_the_database() {
    let server = start_server();
    let mut client = server.connect("client: ");
    for number in 0..3 {
        let mut replica = server.connect("replica: ");
        replica.send(b"*1\r\n$4\r\nsync\r\n");
        read_copy(&mut replica);
        run(&mut client, &format!("SET sync:each {number}"), OK);
        expect_changes(
            &mut replica,
            &["SELECT 0", &format!("SET sync:each {number}")],
        );
    }
}

#[test]
fn psync_works_without_replconf() {
    let server = start_server();
    let mut replica = server.connect("replica: ");
    replica.send(b"PSYNC ? -1\r\n");
    let line = read_line(&mut replica);
    let words: Vec<_> = line.split(' ').collect();
    assert_eq!(
        (words.len(), words[0], words[1].len()),
        (3, "+FULLRESYNC", 40)
    );
    read_copy(&mut replica);
    let mut client = server.connect("client: ");
    run(&mut client, "SET psync:after new", OK);
    expect_changes(&mut replica, &["SELECT 0", "SET psync:after new"]);
}

#[test]
fn a_replica_that_tells_no_port_is_listed_with_port_0() {
    let server = start_server();
    let mut replica = server.connect("replica: ");
    replica.send(b"SYNC\r\n");
    read_copy(&mut replica);
    wait_for_info(&server, "connected_slaves:1");
    wait_for_info(&server, "slave0:ip=127.0.0.1,port=0,state=online,offset=0,");
    drop(replica);
    wait_for_info(&server, "connected_slaves:0");
}

#[test]
fn sync_is_refused_with_arguments_after_replies_and_in_multi() {
    let server = start_server();
    let mut client = server.connect("client: ");
    let wrong = b"-ERR wrong number of arguments for 'sync' command\r\n";
    run(&mut client, "SYNC now", wrong);
    let wrong = b"-ERR wrong number of arguments for 'psync' command\r\n";
    run(&mut client, "PSYNC ?", wrong);
    for line in ["SYNC", "PSYNC ? -1"] {
        client.send(format!("SET sync:pending 1\r\n{line}\r\n").as_bytes());
        client.expect_reply(PENDING);
    }
    for (line, name) in [("SYNC", "sync"), ("PSYNC ? -1", "psync")] {
        run(&mut client, "MULTI", OK);
        let error = format!("-ERR Command '{name}' not allowed inside a transaction\r\n");
        run(&mut client, line, error.as_bytes());
        let error = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
        run(&mut client, "EXEC", error);
    }
}
