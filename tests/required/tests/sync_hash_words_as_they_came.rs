use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, run, start_server};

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

// Runs the lines and compares the whole stream with the expected changes.
fn compare(lines: &[(&str, &str)], expected: &[&str]) {
    let server = start_server();
    let mut replica = follow(&server);
    let mut client = server.connect("client: ");
    for (line, reply) in lines {
        run(&mut client, line, reply.as_bytes());
    }
    run(&mut client, "SET stream:end 1", OK);
    let mut changes = Vec::new();
    while changes.last().is_none_or(|last| last != "SET stream:end 1") {
        changes.push(read_change(&mut replica));
    }
    changes.pop();
    assert_eq!(changes.remove(0), "SELECT 0");
    assert_eq!(changes, expected);
}

#[test]
fn hsetex_keeps_the_word_fields_as_it_came() {
    let lines = [
        ("HSETEX new:hash PXAT 4102444800000 fields 1 a 1", ":1\r\n"),
        ("HSETEX new:hash PXAT 4102444800000 Fields 1 b 2", ":1\r\n"),
        (
            "HSETEX new:hash PXAT 4102444800000 FIELDS 2 a 3 c 4",
            ":1\r\n",
        ),
    ];
    let expected = [
        "HSETEX new:hash PXAT 4102444800000 fields 1 a 1",
        "HSETEX new:hash PXAT 4102444800000 Fields 1 b 2",
        "HSETEX new:hash PXAT 4102444800000 FIELDS 2 a 3 c 4",
    ];
    compare(&lines, &expected);
}
