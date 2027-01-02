use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, start_server};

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

// Runs the lines and compares the whole stream with the expected changes.
fn compare(before: &[&str], lines: &[&str], expected: &[&str]) {
    let server = start_server();
    let mut client = server.connect("client: ");
    run_all(&mut client, before);
    let mut replica = follow(&server);
    run_all(&mut client, lines);
    run_all(&mut client, &["SET stream:end 1"]);
    let mut changes = Vec::new();
    while changes.last().is_none_or(|last| last != "SET stream:end 1") {
        changes.push(read_change(&mut replica));
    }
    changes.pop();
    assert_eq!(changes, expected);
}

#[test]
fn the_database_is_selected_inside_of_a_transaction() {
    let lines = ["MULTI", "SET text:one 1", "SET text:two 2", "EXEC"];
    let expected = [
        "MULTI",
        "SELECT 0",
        "SET text:one 1",
        "SET text:two 2",
        "EXEC",
    ];
    compare(&[], &lines, &expected);
}

#[test]
fn each_database_of_a_transaction_is_selected() {
    let lines = [
        "MULTI",
        "SELECT 1",
        "SET text:one 1",
        "SELECT 2",
        "SET text:two 2",
        "EXEC",
        "MULTI",
        "SET text:three 3",
        "SET text:four 4",
        "EXEC",
    ];
    let expected = [
        "MULTI",
        "SELECT 1",
        "SET text:one 1",
        "SELECT 2",
        "SET text:two 2",
        "EXEC",
        "MULTI",
        "SET text:three 3",
        "SET text:four 4",
        "EXEC",
    ];
    compare(&[], &lines, &expected);
}

#[test]
fn publish_selects_the_database_of_its_client() {
    let lines = [
        "PUBLISH news a",
        "SELECT 1",
        "PUBLISH news b",
        "SPUBLISH news c",
    ];
    let expected = [
        "SELECT 0",
        "PUBLISH news a",
        "SELECT 1",
        "PUBLISH news b",
        "SPUBLISH news c",
    ];
    compare(&[], &lines, &expected);
}

#[test]
fn publish_keeps_its_place_in_a_transaction() {
    let lines = ["MULTI", "PUBLISH news a", "EXEC"];
    compare(&[], &lines, &["SELECT 0", "PUBLISH news a"]);
    let lines = [
        "MULTI",
        "SET text:one 1",
        "PUBLISH news a",
        "SET text:two 2",
        "EXEC",
    ];
    let expected = [
        "MULTI",
        "SELECT 0",
        "SET text:one 1",
        "PUBLISH news a",
        "SET text:two 2",
        "EXEC",
    ];
    compare(&[], &lines, &expected);
}

// The times of the claims are left out.
fn compare_claims(lines: &[&str], expected: &[&str]) {
    let server = start_server();
    let mut client = server.connect("client: ");
    let entries = ["1-1", "2-1", "3-1"].map(|id| format!("XADD stream {id} a 1"));
    run_all(&mut client, &entries.each_ref().map(|entry| entry.as_str()));
    run_all(&mut client, &["XGROUP CREATE stream group 0"]);
    let mut replica = follow(&server);
    run_all(&mut client, lines);
    for change in expected {
        let mut words: Vec<_> = read_change(&mut replica)
            .split(' ')
            .map(String::from)
            .collect();
        if words[0] == "XCLAIM" {
            words[7] = "-".into();
        }
        assert_eq!(words.join(" "), *change);
    }
}

#[test]
fn entries_read_by_a_group_are_claimed_one_by_one() {
    let lines = [
        "MULTI",
        "XREADGROUP GROUP group one COUNT 2 STREAMS stream >",
        "XREADGROUP GROUP group one STREAMS stream >",
        "EXEC",
    ];
    let expected = [
        "MULTI",
        "SELECT 0",
        "XCLAIM stream group one 0 1-1 TIME - RETRYCOUNT 1 FORCE JUSTID LASTID 1-1",
        "XCLAIM stream group one 0 2-1 TIME - RETRYCOUNT 1 FORCE JUSTID LASTID 2-1",
        "XGROUP SETID stream group 2-1 ENTRIESREAD 2",
        "XCLAIM stream group one 0 3-1 TIME - RETRYCOUNT 1 FORCE JUSTID LASTID 3-1",
        "XGROUP SETID stream group 3-1 ENTRIESREAD 3",
        "EXEC",
    ];
    compare_claims(&lines, &expected);
}

#[test]
fn claims_are_sent_with_the_last_id_of_the_group() {
    let lines = [
        "XREADGROUP GROUP group one COUNT 2 STREAMS stream >",
        "XCLAIM stream group two 0 1-1",
        "XAUTOCLAIM stream group one 0 2",
    ];
    let expected = [
        "MULTI",
        "SELECT 0",
        "XCLAIM stream group one 0 1-1 TIME - RETRYCOUNT 1 FORCE JUSTID LASTID 1-1",
        "XCLAIM stream group one 0 2-1 TIME - RETRYCOUNT 1 FORCE JUSTID LASTID 2-1",
        "XGROUP SETID stream group 2-1 ENTRIESREAD 2",
        "EXEC",
        "XCLAIM stream group two 0 1-1 TIME - RETRYCOUNT 2 FORCE JUSTID LASTID 2-1",
        "XCLAIM stream group one 0 2-1 TIME - RETRYCOUNT 2 FORCE JUSTID LASTID 2-1",
    ];
    compare_claims(&lines, &expected);
}

#[test]
fn a_read_without_claims_makes_the_consumer() {
    let lines = ["XREADGROUP GROUP group one COUNT 1 NOACK STREAMS stream >"];
    let expected = [
        "MULTI",
        "SELECT 0",
        "XGROUP CREATECONSUMER stream group one",
        "XGROUP SETID stream group 1-1 ENTRIESREAD 1",
        "EXEC",
    ];
    compare_claims(&lines, &expected);
}
