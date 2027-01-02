use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, start_server_with};

// Valkey sends empty lines while the copy is not ready.
fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim().to_string()
}

fn follow(server: &OwnServer) -> Connection {
    let mut connection = server.connect("replica: ");
    connection.send(b"SYNC\r\n");
    let mut line = String::new();
    while line.is_empty() {
        line = read_line(&mut connection);
    }
    connection.receive_exactly(line[1..].parse().unwrap());
    wait_until_followed(server);
    connection
}

// Right after the copy the server can still see it as not done.
fn wait_until_followed(server: &OwnServer) {
    let mut client = server.connect("info: ");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        client.send(b"INFO replication\r\n");
        let length: usize = read_line(&mut client)[1..].parse().unwrap();
        let info = client.receive_exactly(length + 2).to_vec();
        if String::from_utf8(info).unwrap().contains("state=online") {
            return;
        }
        assert!(Instant::now() < deadline, "the replica is not online");
        sleep(Duration::from_millis(5));
    }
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

fn run_all(client: &mut Connection, lines: &[&str]) {
    for line in lines {
        client.send(format!("{line}\r\n").as_bytes());
        read_reply(client);
    }
}

fn read_reply(client: &mut Connection) {
    let line = read_line(client);
    assert!(!line.starts_with('-'), "{line}");
    let length = line[1..].parse().unwrap_or(0);
    match line.as_bytes()[0] {
        b'$' if line != "$-1" => drop(client.receive_exactly(length + 2)),
        b'*' => (0..length).for_each(|_| read_reply(client)),
        _ => {}
    }
}

// Two keys of one shard and of others, whose times have passed when the replica follows.
fn follow_with_ended(names: &[&str]) -> (OwnServer, Connection, Connection) {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let mut client = server.connect("client: ");
    run_all(&mut client, &["DEBUG SET-ACTIVE-EXPIRE 0"]);
    for name in names {
        run_all(&mut client, &[&format!("SET {name} 1 PX 50")]);
    }
    sleep(Duration::from_millis(60));
    let replica = follow(&server);
    (server, client, replica)
}

// The order of the removed keys is not the same on each server, so that they are sorted.
fn compare(names: &[&str], lines: &[&str], is_joined: bool) {
    let (_server, mut client, mut replica) = follow_with_ended(names);
    run_all(&mut client, lines);
    run_all(&mut client, &["SET stream:end 1"]);
    let mut changes = Vec::new();
    while changes.last().is_none_or(|last| last != "SET stream:end 1") {
        changes.push(read_change(&mut replica));
    }
    changes.pop();
    let mut expected = vec!["SELECT 0".to_string()];
    if is_joined {
        expected.insert(0, "MULTI".into());
        assert_eq!(changes.pop().unwrap(), "EXEC");
    }
    let start = expected.len();
    expected.extend(names.iter().map(|name| format!("UNLINK {name}")));
    expected[start..].sort();
    changes[start..].sort();
    assert_eq!(changes, expected, "{lines:?}");
}

const SOME: [&str; 4] = ["gone:a", "gone:b", "gone:c", "gone:d"];

#[test]
fn ended_keys_of_one_command_are_removed_together() {
    compare(&SOME, &["EXISTS gone:a gone:b gone:c gone:d"], true);
    compare(&SOME, &["MGET gone:a gone:b gone:c gone:d"], true);
    compare(&SOME, &["MGET gone:a none gone:b gone:c gone:d"], true);
}

#[test]
fn one_ended_key_is_removed_alone() {
    compare(&SOME[..1], &["EXISTS gone:a none"], false);
    compare(&SOME[..1], &["GET gone:a"], false);
}

#[test]
fn ended_keys_of_a_transaction_are_removed_together() {
    let gets = SOME.map(|name| format!("GET {name}"));
    let mut lines = vec!["MULTI"];
    lines.extend(gets.iter().map(String::as_str));
    lines.push("EXEC");
    compare(&SOME, &lines, true);
    compare(&SOME, &["MULTI", "SCAN 0", "EXEC"], true);
    compare(&SOME, &["MULTI", "RANDOMKEY", "EXEC"], true);
}

// So many keys that some are in the same shard.
#[test]
fn commands_that_look_for_keys_remove_ended_keys_one_by_one() {
    let names: Vec<_> = (0..300).map(|number| format!("gone:{number}")).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    compare(&names, &["SCAN 0 COUNT 100000"], false);
    compare(&names, &["RANDOMKEY"], false);
}
