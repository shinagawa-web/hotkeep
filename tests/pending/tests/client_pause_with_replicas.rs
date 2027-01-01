use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const QUIET: Duration = Duration::from_millis(200);
const PAUSE: Duration = Duration::from_millis(5);
const WRITERS: usize = 4;
const WRITES: usize = 300;
const READS: &[u8] = b"#!lua flags=no-writes\nreturn 1";
const MAY_WRITE: &[u8] = b"#!lua\nreturn 1";

fn read_number(connection: &mut Connection, line: &str) -> usize {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly_within(1, PATIENCE));
    }
    let reply = String::from_utf8(reply).unwrap();
    reply[1..].trim_end().parse().unwrap()
}

#[test]
fn a_replica_has_all_writes_once_the_pause_is_answered() {
    let servers = [start_server(), start_server()];
    let mut primary = servers[0].connect("primary: ");
    let mut replica = servers[1].connect("replica: ");
    let follow = format!("REPLICAOF 127.0.0.1 {}", servers[0].port());
    run(&mut replica, &follow, OK);
    run(&mut primary, "SET first value", OK);
    let deadline = Instant::now() + PATIENCE;
    while read_number(&mut primary, "WAIT 1 1000") == 0 {
        assert!(Instant::now() < deadline, "the replica does not follow");
    }
    let mut writers: Vec<_> = (0..WRITERS)
        .map(|number| servers[0].connect(&format!("writer {number}: ")))
        .collect();
    for round in 0..10 {
        for (number, writer) in writers.iter_mut().enumerate() {
            let keys = (0..WRITES).map(|key| format!("{round}:{number}:{key}"));
            let lines = keys.map(|key| request(&[b"SET", key.as_bytes(), b"value"]));
            writer.send(&lines.collect::<Vec<_>>().concat());
        }
        run(&mut primary, "CLIENT PAUSE 60000 WRITE", OK);
        let count = read_number(&mut primary, "DBSIZE");
        while read_number(&mut replica, "DBSIZE") < count {
            assert!(Instant::now() < deadline, "the replica stays behind");
            sleep(PAUSE);
        }
        sleep(PAUSE);
        assert_eq!(read_number(&mut primary, "DBSIZE"), count);
        assert_eq!(read_number(&mut replica, "DBSIZE"), count);
        run(&mut primary, "CLIENT UNPAUSE", OK);
        for writer in &mut writers {
            writer.expect_reply(&OK.repeat(WRITES));
        }
    }
}

#[test]
fn scripts_that_say_they_only_read_go_on() {
    let server = start_server();
    let [mut first, mut second] = ["first: ", "second: "].map(|name| server.connect(name));
    run(&mut first, "CLIENT PAUSE 60000 WRITE", OK);
    second.send(&request(&[b"EVAL", READS, b"0"]));
    second.expect_reply(b":1\r\n");
    second.send(&request(&[b"EVAL", MAY_WRITE, b"0"]));
    let (received, _) = second.receive_for(QUIET);
    assert!(received.is_empty(), "{}", received.escape_ascii());
    run(&mut first, "CLIENT UNPAUSE", OK);
    second.expect_reply(b":1\r\n");
}

#[test]
fn a_pause_with_more_words_holds_all() {
    let server = start_server();
    let [mut first, mut second] = ["first: ", "second: "].map(|name| server.connect(name));
    run(&mut first, "CLIENT PAUSE 60000 WRITE more", OK);
    second.send(&request(&[b"GET", b"key"]));
    let (received, _) = second.receive_for(QUIET);
    assert!(received.is_empty(), "{}", received.escape_ascii());
    run(&mut first, "CLIENT UNPAUSE", OK);
    second.expect_reply(b"$-1\r\n");
}
