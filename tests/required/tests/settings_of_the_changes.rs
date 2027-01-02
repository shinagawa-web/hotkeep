use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, array, request, run, start_server, start_server_with};

const SECOND: Duration = Duration::from_secs(1);
const PINGS_IN: Duration = Duration::from_secs(5);
const PING: &[u8] = b"*1\r\n$4\r\nPING\r\n";
const NO_NUMBER: &str = "argument couldn't be parsed into an integer";
const NO_SIZE: &str = "argument must be a memory value";

// Valkey sends empty lines while the copy is not ready.
fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim().to_string()
}

fn attach(server: &OwnServer) -> (Connection, String) {
    let mut replica = server.connect("replica: ");
    replica.send(b"PSYNC ? -1\r\n");
    let line = read_line(&mut replica);
    let (id, offset) = line
        .strip_prefix("+FULLRESYNC ")
        .unwrap()
        .split_once(' ')
        .unwrap();
    let next = offset.parse::<u64>().unwrap() + 1;
    let length = read_line(&mut replica)[1..].parse().unwrap();
    replica.receive_exactly(length);
    (replica, format!("PSYNC {id} {next}\r\n"))
}

fn wait_for_no_replica(client: &mut Connection) {
    let deadline = Instant::now() + 20 * SECOND;
    loop {
        client.send(&request(&[b"INFO", b"replication"]));
        let length = read_line(client)[1..].parse::<usize>().unwrap();
        let info = client.receive_exactly(length + 2);
        if String::from_utf8_lossy(&info).contains("connected_slaves:0") {
            return;
        }
        assert!(Instant::now() < deadline, "the replica has not left");
        sleep(SECOND / 50);
    }
}

fn expect_answer(server: &OwnServer, psync: &str, expected: &str) {
    let mut replica = server.connect("replica again: ");
    replica.send(psync.as_bytes());
    let line = read_line(&mut replica);
    assert!(line.starts_with(expected), "{line} is not {expected}");
}

fn expect_setting(connection: &mut Connection, name: &str, value: &str) {
    run(
        connection,
        &format!("CONFIG GET {name}"),
        &array(&[name, value]),
    );
}

fn expect_refused(connection: &mut Connection, name: &str, value: &str, reason: &str) {
    let error =
        format!("-ERR CONFIG SET failed (possibly related to argument '{name}') - {reason}\r\n");
    run(
        connection,
        &format!("CONFIG SET {name} {value}"),
        error.as_bytes(),
    );
}

fn write_much(server: &OwnServer) {
    let mut client = server.connect("client: ");
    let text = "x".repeat(10_000);
    for number in 0..40 {
        run(
            &mut client,
            &format!("SET changes:much:{number} {text}"),
            OK,
        );
    }
}

#[test]
fn the_settings_can_be_read_and_changed() {
    let server = start_server();
    let mut client = server.connect("client: ");
    for (name, before, given, after) in [
        ("repl-ping-replica-period", "10", "7", "7"),
        ("repl-ping-slave-period", "7", "8", "8"),
        ("repl-ping-replica-period", "8", "2147483647", "2147483647"),
        ("repl-backlog-ttl", "3600", "0", "0"),
        ("repl-backlog-size", "10485760", "2mb", "2097152"),
        ("repl-backlog-size", "2097152", "20000", "20000"),
    ] {
        expect_setting(&mut client, name, before);
        run(&mut client, &format!("CONFIG SET {name} {given}"), OK);
        expect_setting(&mut client, name, after);
    }
}

#[test]
fn wrong_values_are_refused() {
    let server = start_server();
    let mut client = server.connect("client: ");
    let period = "argument must be between 1 and 2147483647 inclusive";
    let time = "argument must be between 0 and 9223372036854775807 inclusive";
    let size = "argument must be between 1 and 9223372036854775807 inclusive";
    for (name, value, reason) in [
        ("repl-ping-replica-period", "0", period),
        ("repl-ping-slave-period", "2147483648", period),
        ("repl-ping-replica-period", "often", NO_NUMBER),
        ("repl-backlog-ttl", "-1", time),
        ("repl-backlog-ttl", "1mb", NO_NUMBER),
        ("repl-backlog-size", "0", size),
        ("repl-backlog-size", "18446744073709551615", size),
        ("repl-backlog-size", "-1", NO_SIZE),
        ("repl-backlog-size", "much", NO_SIZE),
    ] {
        expect_refused(&mut client, name, value, reason);
    }
}

#[test]
fn the_settings_are_taken_at_the_start() {
    let arguments = [
        ["--repl-ping-replica-period", "3"],
        ["--repl-backlog-ttl", "77"],
        ["--repl-backlog-size", "1mb"],
    ];
    let server = start_server_with(arguments.as_flattened(), &[]);
    let mut client = server.connect("client: ");
    expect_setting(&mut client, "repl-ping-replica-period", "3");
    expect_setting(&mut client, "repl-backlog-ttl", "77");
    expect_setting(&mut client, "repl-backlog-size", "1048576");
}

#[test]
fn pings_come_as_often_as_the_setting_says() {
    let server = start_server();
    let (mut replica, _) = attach(&server);
    let mut client = server.connect("client: ");
    run(&mut client, "CONFIG SET repl-ping-replica-period 1", OK);
    let start = Instant::now();
    for _ in 0..3 {
        let ping = replica.receive_exactly_within(PING.len(), PINGS_IN);
        assert_eq!(ping.to_ascii_uppercase(), PING);
    }
    assert!(start.elapsed() < PINGS_IN, "{:?}", start.elapsed());
}

#[test]
fn the_changes_are_forgotten_some_time_after_the_last_replica() {
    let server = start_server();
    let mut client = server.connect("client: ");
    let (replica, psync) = attach(&server);
    drop(replica);
    sleep(3 * SECOND);
    expect_answer(&server, &psync, "+CONTINUE");
    run(&mut client, "CONFIG SET repl-backlog-ttl 1", OK);
    sleep(4 * SECOND);
    expect_answer(&server, &psync, "+FULLRESYNC");
}

#[test]
fn the_changes_are_kept_when_the_time_is_0() {
    let server = start_server_with(&["--repl-backlog-ttl", "0"], &[]);
    let (replica, psync) = attach(&server);
    drop(replica);
    sleep(3 * SECOND);
    expect_answer(&server, &psync, "+CONTINUE");
}

#[test]
fn only_the_last_changes_are_kept() {
    for (size, expected) in [("20000", "+FULLRESYNC"), ("1mb", "+CONTINUE")] {
        let server = start_server();
        let mut client = server.connect("client: ");
        run(
            &mut client,
            &format!("CONFIG SET repl-backlog-size {size}"),
            OK,
        );
        let (replica, psync) = attach(&server);
        drop(replica);
        // The changes that a replica still reads are kept beyond the size.
        wait_for_no_replica(&mut client);
        write_much(&server);
        expect_answer(&server, &psync, expected);
    }
}
