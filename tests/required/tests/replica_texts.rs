use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, start_server};

const LARGE: usize = 50_000;
const EXPIRIES: [&str; 7] = [
    "PEXPIRETIME stream",
    "PEXPIRETIME text",
    "PEXPIRETIME list",
    "PEXPIRETIME hash",
    "PEXPIRETIME kept",
    "PEXPIRETIME seconds",
    "PEXPIRETIME millis",
];

fn answer(connection: &mut Connection, words: &[&[u8]]) -> Vec<u8> {
    let end = bulk(b"end of the reply");
    connection.send(&request(words));
    connection.send(&request(&[b"PING", b"end of the reply"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
    reply
}

fn wait_until_same(primary: &mut Connection, replica: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let deadline = Instant::now() + Duration::from_secs(10);
    while answer(replica, &words) != answer(primary, &words) {
        assert!(Instant::now() < deadline, "{line} differs on the replica");
        sleep(Duration::from_millis(5));
    }
}

fn follow(replica: &mut Connection, primary: &mut Connection, server: &OwnServer) {
    run(primary, "SET started yes", OK);
    run(
        replica,
        &format!("REPLICAOF 127.0.0.1 {}", server.port()),
        OK,
    );
    wait_until_same(primary, replica, "GET started");
}

#[test]
fn large_texts_set_together_arrive() {
    let (first, second) = (start_server(), start_server());
    let mut primary = first.connect("primary: ");
    let mut replica = second.connect("replica: ");
    follow(&mut replica, &mut primary, &first);
    let texts = (*b"abc").map(|byte| vec![byte; LARGE]);
    let words: [&[u8]; 7] = [
        b"MSET", b"one", &texts[0], b"two", &texts[1], b"three", &texts[2],
    ];
    assert!(answer(&mut primary, &words).starts_with(OK));
    run(&mut primary, "SELECT 2", OK);
    run(&mut primary, "MSET one 1 two 2", OK);
    run(&mut primary, "SET three 3 PX 1000000", OK);
    run(&mut replica, "SELECT 2", OK);
    for line in ["MGET one two three", "PEXPIRETIME three"] {
        wait_until_same(&mut primary, &mut replica, line);
    }
    run(&mut primary, "SELECT 0", OK);
    run(&mut replica, "SELECT 0", OK);
    wait_until_same(&mut primary, &mut replica, "MGET one two three");
}

#[test]
fn expiries_of_every_command_and_type_arrive() {
    let (first, second) = (start_server(), start_server());
    let mut primary = first.connect("primary: ");
    let mut replica = second.connect("replica: ");
    follow(&mut replica, &mut primary, &first);
    for (line, reply) in [
        ("MSET text 1 kept 1 seconds 1 millis 1 past 1", "+OK\r\n"),
        ("RPUSH list a b", ":2\r\n"),
        ("HSET hash a 1", ":1\r\n"),
        ("XADD stream 1-1 a 1", "$3\r\n1-1\r\n"),
        ("EXPIRE stream 1000", ":1\r\n"),
        ("EXPIRE text 1000", ":1\r\n"),
        ("EXPIRE text 2000 GT", ":1\r\n"),
        ("PEXPIRE list 1000000", ":1\r\n"),
        ("EXPIRE hash 1000 NX", ":1\r\n"),
        ("EXPIRE hash 9000 NX", ":0\r\n"),
        ("EXPIREAT seconds 9999999999", ":1\r\n"),
        ("PEXPIREAT millis 9999999999999", ":1\r\n"),
        ("EXPIRE kept 1000", ":1\r\n"),
        ("PERSIST kept", ":1\r\n"),
        ("EXPIRE past -1", ":1\r\n"),
        ("EXPIRE missing 10", ":0\r\n"),
    ] {
        run(&mut primary, line, reply.as_bytes());
    }
    for line in EXPIRIES {
        wait_until_same(&mut primary, &mut replica, line);
    }
    wait_until_same(&mut primary, &mut replica, "EXISTS past");
    wait_until_same(&mut primary, &mut replica, "LRANGE list 0 -1");
    wait_until_same(&mut primary, &mut replica, "HGET hash a");
    wait_until_same(&mut primary, &mut replica, "GET text");
}

#[test]
fn short_commands_are_refused_with_a_replica() {
    let (first, second) = (start_server(), start_server());
    let mut primary = first.connect("primary: ");
    let mut replica = second.connect("replica: ");
    follow(&mut replica, &mut primary, &first);
    run(&mut primary, "RPUSH key a", b":1\r\n");
    for name in [
        "expire",
        "pexpire",
        "expireat",
        "pexpireat",
        "hdel",
        "hset",
        "lpush",
        "rpush",
        "sadd",
        "srem",
        "xadd",
        "zadd",
        "zrem",
    ] {
        let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
        run(&mut primary, &format!("{name} key"), error.as_bytes());
    }
    run(&mut primary, "RPUSH key b", b":2\r\n");
    wait_until_same(&mut primary, &mut replica, "LRANGE key 0 -1");
}
