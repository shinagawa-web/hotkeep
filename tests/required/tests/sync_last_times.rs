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

const LAST: &str = "4102444800000";

#[test]
fn msetex_is_sent_with_one_time() {
    let lines = [
        "MSETEX 1 text:one 1 EXAT 4102444700 EXAT 4102444800",
        "MSETEX 1 text:one 2 exat 4102444700 XX EXAT 4102444800",
        "MSETEX 1 text:one 3 EXAT 4102444700 EXAT 4102444800 XX",
    ];
    let expected = [
        "SELECT 0",
        &format!("MSETEX 1 text:one 1 PXAT {LAST}"),
        &format!("MSETEX 1 text:one 2 XX PXAT {LAST}"),
        &format!("MSETEX 1 text:one 3 PXAT {LAST} XX"),
    ];
    compare(&[], &lines, &expected);
}

#[test]
fn a_time_in_milliseconds_is_sent_as_it_came() {
    let lines = [
        &format!("MSETEX 2 text:one 1 text:two 2 pxat {LAST}"),
        &format!("SET text:one 1 pxat {LAST}"),
        &format!("SET text:one 1 XX pxat {LAST} GET"),
        &format!("SET text:one 2 IFEQ 1 PXAT {LAST}"),
        &format!("SET text:one 1 NX pxat {LAST}"),
        "SET PXAT 1 EXAT 4102444800",
    ];
    let expected = [
        "SELECT 0",
        lines[0],
        lines[1],
        lines[2],
        lines[3],
        &format!("SET PXAT 1 PXAT {LAST}"),
    ];
    compare(&[], &lines, &expected);
}
