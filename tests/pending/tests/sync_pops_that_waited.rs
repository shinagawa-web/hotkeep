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

fn wait_until_blocked(client: &mut Connection, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        client.send(b"INFO clients\r\n");
        let length: usize = read_line(client)[1..].parse().unwrap();
        let info = client.receive_exactly(length + 2).to_vec();
        let wanted = format!("blocked_clients:{count}\r\n");
        if String::from_utf8(info).unwrap().contains(&wanted) {
            return;
        }
        assert!(Instant::now() < deadline, "{count} clients do not wait");
        sleep(Duration::from_millis(5));
    }
}

// The waiting lines are sent one after the other, then the writes in one piece.
fn compare(waiting: &[&str], writes: &[&str], expected: &[&str]) {
    let server = start_server();
    let mut replica = follow(&server);
    let mut client = server.connect("client: ");
    let mut waiters = Vec::new();
    for line in waiting {
        let mut waiter = server.connect("waiter: ");
        waiter.send(format!("{line}\r\n").as_bytes());
        waiters.push(waiter);
        wait_until_blocked(&mut client, waiters.len());
    }
    let mut writer = server.connect("writer: ");
    writer.send((writes.join("\r\n") + "\r\n").as_bytes());
    for _ in writes {
        assert!(!read_line(&mut writer).starts_with('-'));
    }
    wait_until_blocked(&mut client, 0);
    assert_eq!(read_until_end(&mut replica, &mut client), expected);
}

#[test]
fn a_pop_that_waited_comes_right_after_the_push() {
    for (line, push, pop) in [
        (
            "BLPOP wait:no wait:key 0",
            "RPUSH wait:key a b",
            "LPOP wait:key",
        ),
        ("BRPOP wait:key 0", "RPUSH wait:key a b", "RPOP wait:key"),
        (
            "BZPOPMIN wait:key 0",
            "ZADD wait:key 1 a 2 b",
            "ZPOPMIN wait:key",
        ),
        (
            "BZPOPMAX wait:key 0",
            "ZADD wait:key 1 a 2 b",
            "ZPOPMAX wait:key",
        ),
        (
            "BLMPOP 0 1 wait:key LEFT COUNT 2",
            "RPUSH wait:key a b c",
            "LPOP wait:key 2",
        ),
    ] {
        let writes = ["SET text:one 1", push, "SET text:two 2"];
        compare(
            &[line],
            &writes,
            &["SET text:one 1", push, pop, "SET text:two 2"],
        );
    }
}

#[test]
fn a_pop_that_empties_the_key_is_sent_as_a_pop() {
    for (line, push, pop) in [
        ("BLPOP wait:key 0", "RPUSH wait:key a", "LPOP wait:key"),
        ("BRPOP wait:key 0", "RPUSH wait:key a", "RPOP wait:key"),
        (
            "BZPOPMIN wait:key 0",
            "ZADD wait:key 1 a",
            "ZPOPMIN wait:key",
        ),
        (
            "BZPOPMAX wait:key 0",
            "ZADD wait:key 1 a",
            "ZPOPMAX wait:key",
        ),
    ] {
        compare(&[line], &[push], &[push, pop]);
    }
}

#[test]
fn a_pop_comes_after_the_whole_transaction() {
    let writes = ["MULTI", "RPUSH wait:key a b", "SET text:one 1", "EXEC"];
    let server = start_server();
    let mut replica = follow(&server);
    let mut client = server.connect("client: ");
    run(&mut client, "SET text:zero 1", OK);
    let mut waiter = server.connect("waiter: ");
    waiter.send(b"BLPOP wait:key 0\r\n");
    wait_until_blocked(&mut client, 1);
    for (line, reply) in
        writes
            .iter()
            .zip([OK, b"+QUEUED\r\n", b"+QUEUED\r\n", b"*2\r\n:2\r\n+OK\r\n"])
    {
        run(&mut client, line, reply);
    }
    wait_until_blocked(&mut client, 0);
    let expected = [&["SET text:zero 1"], &writes[..], &["LPOP wait:key"]].concat();
    assert_eq!(read_until_end(&mut replica, &mut client), expected);
}

#[test]
fn moves_that_waited_are_sent_as_one_move_each() {
    let waiting = [
        "BLMOVE wait:one wait:two LEFT RIGHT 0",
        "BRPOPLPUSH wait:two wait:three 0",
        "BLPOP wait:three 0",
    ];
    let writes = ["SET text:one 1", "LPUSH wait:one a", "SET text:two 2"];
    let expected = [
        "SET text:one 1",
        "LPUSH wait:one a",
        "LMOVE wait:one wait:two LEFT RIGHT",
        "RPOPLPUSH wait:two wait:three",
        "LPOP wait:three",
        "SET text:two 2",
    ];
    compare(&waiting, &writes, &expected);
}

#[test]
fn moves_at_once_are_sent_as_one_move_each() {
    let server = start_server();
    let mut replica = follow(&server);
    let mut client = server.connect("client: ");
    let lines = [
        ("RPUSH wait:one a b c d", ":4\r\n"),
        ("LMOVE wait:one wait:two LEFT RIGHT", "$1\r\na\r\n"),
        ("RPOPLPUSH wait:one wait:two", "$1\r\nd\r\n"),
        ("BLMOVE wait:one wait:two RIGHT LEFT 1", "$1\r\nc\r\n"),
        ("BRPOPLPUSH wait:one wait:two 1", "$1\r\nb\r\n"),
    ];
    for (line, reply) in lines {
        run(&mut client, line, reply.as_bytes());
    }
    let expected = [
        "RPUSH wait:one a b c d",
        "LMOVE wait:one wait:two LEFT RIGHT",
        "RPOPLPUSH wait:one wait:two",
        "LMOVE wait:one wait:two RIGHT LEFT",
        "RPOPLPUSH wait:one wait:two",
    ];
    assert_eq!(read_until_end(&mut replica, &mut client), expected);
}
