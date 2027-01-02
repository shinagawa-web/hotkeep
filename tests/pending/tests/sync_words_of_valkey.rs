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
const ONE: &str = ":1\r\n";
const TWO: &str = ":2\r\n";

#[test]
fn pops_of_many_are_sent_as_pops_with_a_count() {
    for (line, reply, pop) in [
        (
            "ZMPOP 2 pop:no pop:zset MIN",
            "*2\r\n$8\r\npop:zset\r\n*1\r\n*2\r\n$1\r\na\r\n$1\r\n1\r\n",
            "ZPOPMIN pop:zset 1",
        ),
        (
            "ZMPOP 1 pop:zset MAX COUNT 9",
            "*2\r\n$8\r\npop:zset\r\n*2\r\n*2\r\n$1\r\nb\r\n$1\r\n2\r\n*2\r\n$1\r\na\r\n$1\r\n1\r\n",
            "ZPOPMAX pop:zset 2",
        ),
        (
            "BZMPOP 1 1 pop:zset MIN COUNT 1",
            "*2\r\n$8\r\npop:zset\r\n*1\r\n*2\r\n$1\r\na\r\n$1\r\n1\r\n",
            "ZPOPMIN pop:zset 1",
        ),
    ] {
        let lines = [("ZADD pop:zset 1 a 2 b", TWO), (line, reply)];
        compare(&lines, &["ZADD pop:zset 1 a 2 b", pop]);
    }
    for (line, reply, pop) in [
        (
            "LMPOP 2 pop:no pop:list LEFT",
            "*2\r\n$8\r\npop:list\r\n*1\r\n$1\r\na\r\n",
            "LPOP pop:list 1",
        ),
        (
            "LMPOP 1 pop:list RIGHT COUNT 9",
            "*2\r\n$8\r\npop:list\r\n*2\r\n$1\r\nb\r\n$1\r\na\r\n",
            "RPOP pop:list 2",
        ),
        (
            "BLMPOP 1 1 pop:list LEFT COUNT 2",
            "*2\r\n$8\r\npop:list\r\n*2\r\n$1\r\na\r\n$1\r\nb\r\n",
            "LPOP pop:list 2",
        ),
        ("LTRIM pop:list 5 6", DONE, "LTRIM pop:list 5 6"),
    ] {
        let lines = [("RPUSH pop:list a b", TWO), (line, reply)];
        compare(&lines, &["RPUSH pop:list a b", pop]);
    }
}

#[test]
fn a_pop_that_empties_a_key_with_a_time_is_sent_as_a_pop() {
    let lines = [
        ("RPUSH pop:list a", ONE),
        ("PEXPIREAT pop:list 4102444800000", ONE),
        ("LPOP pop:list", "$1\r\na\r\n"),
    ];
    let expected = [
        "RPUSH pop:list a",
        "PEXPIREAT pop:list 4102444800000",
        "LPOP pop:list",
    ];
    compare(&lines, &expected);
}

#[test]
fn writes_that_make_a_key_are_sent_as_they_came() {
    for (line, reply) in [
        ("RPUSH new:key a b", TWO),
        ("LPUSH new:key a b", TWO),
        ("SADD new:key a b", TWO),
        ("ZADD new:key 1 a 2 b", TWO),
        ("HSET new:key a 1 b 2", TWO),
        ("XADD new:key 1-1 a 1", "$3\r\n1-1\r\n"),
    ] {
        compare(&[(line, reply)], &[line]);
    }
}

#[test]
fn hsetex_leaves_out_its_conditions() {
    let line = "HSETEX new:hash FNX PXAT 4102444800000 FIELDS 1 a 1";
    compare(
        &[(line, ONE)],
        &["HSETEX new:hash PXAT 4102444800000 FIELDS 1 a 1"],
    );
}

#[test]
fn counters_and_texts_are_sent_as_commands() {
    let lines = [
        ("SET text:one 5", DONE),
        ("INCR text:one", ":6\r\n"),
        ("INCRBY text:one 3", ":9\r\n"),
        ("DECR text:one", ":8\r\n"),
        ("DECRBY text:one 3", ":5\r\n"),
        ("SETNX text:two 1", ONE),
        ("SETNX text:two 1", ":0\r\n"),
        ("SET text:one GET IFEQ 5 GET", "$1\r\n5\r\n"),
        ("SET text:one 7 KEEPTTL", DONE),
    ];
    let expected = [
        "SET text:one 5",
        "INCR text:one",
        "INCRBY text:one 3",
        "DECR text:one",
        "DECRBY text:one 3",
        "SETNX text:two 1",
        "SET text:one GET IFEQ 5",
        "SET text:one 7 KEEPTTL",
    ];
    compare(&lines, &expected);
}

#[test]
fn msetex_is_sent_with_the_time_in_milliseconds() {
    let lines = [
        ("MSETEX 2 text:one 1 text:two 2 EXAT 4102444800", ONE),
        ("MSETEX 2 text:one 3 text:two 4 KEEPTTL", ONE),
        ("MSETEX 1 text:one 3 NX", ":0\r\n"),
    ];
    let expected = [
        "MSETEX 2 text:one 1 text:two 2 PXAT 4102444800000",
        "MSETEX 2 text:one 3 text:two 4 KEEPTTL",
    ];
    compare(&lines, &expected);
}

#[test]
fn all_writes_of_a_transaction_are_sent() {
    let queued = "+QUEUED\r\n";
    let lines = [
        ("SET text:one 0", DONE),
        ("MULTI", DONE),
        ("SET text:one 1", queued),
        ("INCR text:one", queued),
        ("RPUSH new:list a", queued),
        ("EXEC", "*3\r\n+OK\r\n:2\r\n:1\r\n"),
    ];
    let expected = [
        "SET text:one 0",
        "MULTI",
        "SET text:one 1",
        "INCR text:one",
        "RPUSH new:list a",
        "EXEC",
    ];
    compare(&lines, &expected);
}
