use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_server};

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
            let length: usize = read_line(connection)[1..].parse().unwrap();
            let word = connection.receive_exactly(length + 2)[..length].to_vec();
            words.push(String::from_utf8_lossy(&word).into_owned());
        }
        words[0].make_ascii_uppercase();
        if words[0] != "PING" {
            return words.join(" ");
        }
    }
}

fn read_until_end(replica: &mut Connection, client: &mut Connection) -> Vec<String> {
    run(client, "SET stream:end 1", OK);
    let mut changes = Vec::new();
    while changes.last().is_none_or(|last| last != "SET stream:end 1") {
        changes.push(read_change(replica));
    }
    changes.pop();
    assert_eq!(changes.remove(0), "SELECT 0");
    changes
}

fn dump(client: &mut Connection, key: &str) -> Vec<u8> {
    client.send(format!("DUMP {key}\r\n").as_bytes());
    let length: usize = read_line(client)[1..].parse().unwrap();
    client.receive_exactly(length + 2)[..length].to_vec()
}

// Replaces the value, which ends with the version and the sum of the server that wrote it.
fn hide_value(change: &str) -> String {
    let words: Vec<_> = change.split(' ').collect();
    assert_eq!(words[0], "RESTORE", "{change}");
    assert!(words[3].starts_with("\0\u{5}hello"), "{change}");
    [&words[..3], &["VALUE"], &words[4..]].concat().join(" ")
}

#[test]
fn a_restored_text_is_sent_as_restore() {
    let server = start_server();
    let mut client = server.connect("client: ");
    run(&mut client, "SET text:old hello", OK);
    let value = dump(&mut client, "text:old");
    let mut replica = follow(&server);
    for (time, options) in [
        ("0", ""),
        ("0", "REPLACE"),
        ("4102444800000", "ABSTTL REPLACE FREQ 3"),
        ("4102444800000", "REPLACE IDLETIME 7 absttl"),
    ] {
        let mut words = vec![&b"RESTORE"[..], b"text:new", time.as_bytes(), &value];
        words.extend(options.split_whitespace().map(str::as_bytes));
        client.send(&request(&words));
        assert_eq!(read_line(&mut client), "+OK");
    }
    let changes = read_until_end(&mut replica, &mut client);
    let changes: Vec<_> = changes.iter().map(|change| hide_value(change)).collect();
    let expected = [
        "RESTORE text:new 0 VALUE",
        "RESTORE text:new 0 VALUE REPLACE",
        "RESTORE text:new 4102444800000 VALUE ABSTTL REPLACE FREQ 3",
        "RESTORE text:new 4102444800000 VALUE REPLACE IDLETIME 7 absttl",
    ];
    assert_eq!(changes, expected);
}

#[test]
fn a_time_from_now_is_sent_as_a_point_in_time() {
    let server = start_server();
    let mut client = server.connect("client: ");
    run(&mut client, "SET text:old hello", OK);
    let value = dump(&mut client, "text:old");
    let mut replica = follow(&server);
    client.send(&request(&[
        b"RESTORE",
        b"text:new",
        b"900000",
        &value,
        b"REPLACE",
    ]));
    assert_eq!(read_line(&mut client), "+OK");
    client.send(b"PEXPIRETIME text:new\r\n");
    let end = read_line(&mut client)[1..].to_string();
    let changes = read_until_end(&mut replica, &mut client);
    assert_eq!(changes.len(), 1);
    let expected = format!("RESTORE text:new {end} VALUE REPLACE ABSTTL");
    assert_eq!(hide_value(&changes[0]), expected);
}
