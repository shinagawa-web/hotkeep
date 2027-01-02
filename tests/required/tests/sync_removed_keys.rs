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
    connection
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

const DONE: &str = "+OK\r\n";
const ONE: &str = ":1\r\n";

#[test]
fn a_time_in_the_past_unlinks() {
    for (line, reply) in [
        ("SET gone:key 2 EXAT 1000", DONE),
        ("SET gone:key 2 PXAT 1000 GET", "$1\r\n1\r\n"),
        ("GETEX gone:key EXAT 1000", "$1\r\n1\r\n"),
        ("EXPIRE gone:key -1", ONE),
        ("PEXPIREAT gone:key 1000", ONE),
    ] {
        let lines = [("SET gone:key 1", DONE), (line, reply)];
        compare(&lines, &["SET gone:key 1", "UNLINK gone:key"]);
    }
}

#[test]
fn commands_that_delete_send_del() {
    for (line, reply) in [
        ("DEL gone:key", ONE),
        ("GETDEL gone:key", "$1\r\n1\r\n"),
        ("DELIFEQ gone:key 1", ONE),
    ] {
        let lines = [
            ("SET gone:key 1", DONE),
            ("DELIFEQ gone:key 2", ":0\r\n"),
            (line, reply),
        ];
        compare(&lines, &["SET gone:key 1", "DEL gone:key"]);
    }
}

#[test]
fn unlink_sends_unlink() {
    let lines = [("SET gone:key 1", DONE), ("UNLINK gone:key", ONE)];
    compare(&lines, &["SET gone:key 1", "UNLINK gone:key"]);
}

#[test]
fn a_read_of_an_ended_key_unlinks() {
    let server = start_server();
    let mut replica = follow(&server);
    let mut client = server.connect("client: ");
    run(&mut client, "SET gone:soon 1 PX 20", OK);
    std::thread::sleep(std::time::Duration::from_millis(30));
    run(&mut client, "GET gone:soon", b"$-1\r\n");
    assert_eq!(read_change(&mut replica), "SELECT 0");
    assert!(read_change(&mut replica).starts_with("SET gone:soon 1 PXAT "));
    assert_eq!(read_change(&mut replica), "UNLINK gone:soon");
}
