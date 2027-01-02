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

const DONE: &str = "+OK\r\n";
const ZERO: &str = ":0\r\n";
const ONE: &str = ":1\r\n";
const TWO: &str = ":2\r\n";

#[test]
fn smove_is_sent_as_one() {
    let lines = [
        ("SADD set:one a b", TWO),
        ("SMOVE set:one set:two a", ONE),
        ("SMOVE set:one set:two b", ONE),
        ("SMOVE set:one set:two c", ZERO),
        ("SMOVE set:two set:two a", ONE),
    ];
    let expected = [
        "SADD set:one a b",
        "SMOVE set:one set:two a",
        "SMOVE set:one set:two b",
    ];
    compare(&lines, &expected);
}

#[test]
fn hash_writes_are_sent_as_they_came() {
    let lines = [
        ("HMSET new:hash a 1 b 2", DONE),
        ("HMSET new:hash c 3", DONE),
        ("HINCRBY new:hash a 4", ":5\r\n"),
        ("HSETNX new:hash a 1", ZERO),
        ("HSETNX new:hash d 1", ONE),
        ("HDEL new:hash a no", ONE),
        ("HGETDEL new:hash FIELDS 1 b", "*1\r\n$1\r\n2\r\n"),
        ("HGETDEL new:hash FIELDS 1 no", "*1\r\n$-1\r\n"),
        ("HDEL new:hash c d", TWO),
        ("HINCRBY new:hash a 1", ONE),
        ("HGETDEL new:hash FIELDS 1 a", "*1\r\n$1\r\n1\r\n"),
        ("HSETNX new:hash a 1", ONE),
    ];
    let expected = [
        "HMSET new:hash a 1 b 2",
        "HMSET new:hash c 3",
        "HINCRBY new:hash a 4",
        "HSETNX new:hash d 1",
        "HDEL new:hash a no",
        "HGETDEL new:hash FIELDS 1 b",
        "HDEL new:hash c d",
        "HINCRBY new:hash a 1",
        "HGETDEL new:hash FIELDS 1 a",
        "HSETNX new:hash a 1",
    ];
    compare(&lines, &expected);
}

#[test]
fn zincrby_is_sent_as_it_came() {
    let lines = [
        ("ZINCRBY new:zset 1 a", "$1\r\n1\r\n"),
        ("ZINCRBY new:zset 1.5 a", "$3\r\n2.5\r\n"),
    ];
    compare(&lines, &["ZINCRBY new:zset 1 a", "ZINCRBY new:zset 1.5 a"]);
}

#[test]
fn places_are_sent_as_scores() {
    let lines = [
        (
            "GEOADD places 13.361389 38.115556 P 15.087269 37.502669 C",
            TWO,
        ),
        ("GEOADD places XX CH 13.5 38 P", ONE),
        ("GEOADD places nx 13.5 38 P 13.5 38 Q", ONE),
    ];
    let expected = [
        "ZADD places 3479099956230698 P 3479447370796909 C",
        "ZADD places XX CH 3479097324432493 P",
        "ZADD places nx 3479097324432493 P 3479097324432493 Q",
    ];
    compare(&lines, &expected);
}

#[test]
fn copies_and_moves_are_sent_as_they_came() {
    let lines = [
        ("SET text:one 1", DONE),
        ("COPY text:one text:two", ONE),
        ("COPY text:one text:two", ZERO),
        ("COPY text:one text:two REPLACE", ONE),
        ("COPY text:one text:two DB 1", ONE),
        ("RENAMENX text:one text:two", ZERO),
        ("RENAMENX text:one text:three", ONE),
        ("MOVE text:three 1", ONE),
    ];
    let expected = [
        "SET text:one 1",
        "COPY text:one text:two",
        "COPY text:one text:two REPLACE",
        "COPY text:one text:two DB 1",
        "RENAMENX text:one text:three",
        "MOVE text:three 1",
    ];
    compare(&lines, &expected);
}

#[test]
fn deletes_of_several_keys_are_sent_as_one() {
    let lines = [
        ("SET text:one 1", DONE),
        ("SET text:two 2", DONE),
        ("DEL text:one text:two text:no", TWO),
        ("DEL text:one text:two", ZERO),
        ("SET text:one 1", DONE),
        ("SET text:two 2", DONE),
        ("UNLINK text:one text:no text:two", TWO),
    ];
    let expected = [
        "SET text:one 1",
        "SET text:two 2",
        "DEL text:one text:two text:no",
        "SET text:one 1",
        "SET text:two 2",
        "UNLINK text:one text:no text:two",
    ];
    compare(&lines, &expected);
}

#[test]
fn msetnx_is_sent_as_it_came() {
    let lines = [
        ("MSETNX text:one 1 text:two 2", ONE),
        ("MSETNX text:one 1 text:three 2", ZERO),
    ];
    compare(&lines, &["MSETNX text:one 1 text:two 2"]);
}
