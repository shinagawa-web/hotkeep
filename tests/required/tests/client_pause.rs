use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(10);
const QUIET: Duration = Duration::from_millis(200);
const PAUSE: Duration = Duration::from_millis(5);
const QUEUED: &[u8] = b"+QUEUED\r\n";
const NOTHING: &[u8] = b"$-1\r\n";
const WRITERS: usize = 8;

fn connect(server: &OwnServer) -> [Connection; 2] {
    ["first: ", "second: "].map(|name| server.connect(name))
}

fn receive_line(connection: &mut Connection) -> String {
    let mut line = String::new();
    while !line.ends_with("\r\n") {
        line.push(connection.receive_exactly(1)[0].into());
    }
    line
}

fn information(connection: &mut Connection, field: &str) -> String {
    connection.send(&request(&[b"INFO"]));
    let start = receive_line(connection);
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    let text = String::from_utf8(text).unwrap();
    let mut lines = text.lines().filter_map(|line| line.split_once(':'));
    let found = lines.find(|(name, _)| *name == field);
    found.expect(field).1.into()
}

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn expect_silence(connection: &mut Connection) {
    let (received, _) = connection.receive_for(QUIET);
    assert_eq!(String::from_utf8_lossy(&received), "");
}

fn wait_for_blocked(connection: &mut Connection, count: &str) {
    let deadline = Instant::now() + PATIENCE;
    while information(connection, "blocked_clients") != count {
        assert!(Instant::now() < deadline, "not {count} blocked clients");
        sleep(PAUSE);
    }
}

#[test]
fn writes_wait_and_reads_go_on() {
    let server = start_server();
    let [mut first, mut second] = connect(&server);
    run(&mut first, "SET key before", OK);
    run(&mut first, "CLIENT PAUSE 60000 WRITE", OK);
    run(&mut second, "GET key", &bulk(b"before"));
    send(&mut second, "SET key after");
    expect_silence(&mut second);
    wait_for_blocked(&mut first, "1");
    run(&mut first, "GET key", &bulk(b"before"));
    run(&mut first, "CLIENT UNPAUSE", OK);
    second.expect_reply(OK);
    run(&mut first, "GET key", &bulk(b"after"));
    assert_eq!(information(&mut first, "blocked_clients"), "0");
}

#[test]
fn replies_before_a_held_write_are_sent() {
    let server = start_server();
    let [mut first, mut second] = connect(&server);
    run(&mut first, "CLIENT PAUSE 60000 WRITE", OK);
    let lines = [
        request(&[b"PING"]),
        request(&[b"SET", b"key", b"value"]),
        request(&[b"GET", b"key"]),
    ];
    second.send(&lines.concat());
    second.expect_reply(b"+PONG\r\n");
    expect_silence(&mut second);
    run(&mut first, "CLIENT UNPAUSE", OK);
    second.expect_reply(&[OK, &bulk(b"value")].concat());
}

#[test]
fn a_pause_of_all_holds_reads_until_its_time_is_over() {
    for line in ["CLIENT PAUSE 400", "client pause 400 all"] {
        let server = start_server();
        let [mut first, mut second] = connect(&server);
        let start = Instant::now();
        run(&mut first, line, OK);
        run(&mut second, "GET key", NOTHING);
        let time = start.elapsed();
        assert!(time >= Duration::from_millis(390), "after {time:?}");
        run(&mut first, "SET key value", OK);
    }
}

#[test]
fn a_shorter_pause_does_not_shorten_the_one_before() {
    let server = start_server();
    let [mut first, mut second] = connect(&server);
    run(&mut first, "CLIENT PAUSE 60000 WRITE", OK);
    run(&mut first, "CLIENT PAUSE 1 WRITE", OK);
    sleep(QUIET);
    send(&mut second, "SET key value");
    expect_silence(&mut second);
    run(&mut first, "CLIENT UNPAUSE", OK);
    second.expect_reply(OK);
}

#[test]
fn a_pause_of_writes_does_not_let_reads_go_on() {
    let server = start_server();
    let mut first = server.connect("first: ");
    let start = Instant::now();
    let lines = ["400", "ALL", "1", "WRITE"].map(str::as_bytes);
    let [long, all, short, write] = lines;
    let both = [
        request(&[b"MULTI"]),
        request(&[b"CLIENT", b"PAUSE", long, all]),
        request(&[b"CLIENT", b"PAUSE", short, write]),
        request(&[b"EXEC"]),
        request(&[b"GET", b"key"]),
    ];
    first.send(&both.concat());
    first.expect_reply(&[OK, QUEUED, QUEUED, b"*2\r\n", OK, OK, NOTHING].concat());
    let time = start.elapsed();
    assert!(time >= Duration::from_millis(390), "after {time:?}");
}

#[test]
fn commands_that_replicas_get_wait_too() {
    let server = start_server();
    let [mut first, mut second] = connect(&server);
    run(&mut first, "PFADD counted member", b":1\r\n");
    let lines = [
        ("PFCOUNT counted", &b":1\r\n"[..]),
        ("PUBLISH channel text", b":0\r\n"),
        ("EVAL return(1) 0", b":1\r\n"),
        ("DEL missing", b":0\r\n"),
        ("FLUSHALL", OK),
    ];
    for (line, reply) in lines {
        run(&mut first, "CLIENT PAUSE 60000 WRITE", OK);
        send(&mut second, line);
        expect_silence(&mut second);
        run(&mut first, "CLIENT UNPAUSE", OK);
        second.expect_reply(reply);
    }
    run(&mut first, "CLIENT PAUSE 60000 WRITE", OK);
    run(&mut second, "EVAL_RO return(1) 0", b":1\r\n");
    run(
        &mut second,
        "SET key",
        b"-ERR wrong number of arguments for 'set' command\r\n",
    );
    run(&mut second, "CLIENT UNPAUSE", OK);
}

#[test]
fn transactions_wait_when_they_write() {
    let server = start_server();
    let [mut first, mut second] = connect(&server);
    run(&mut second, "MULTI", OK);
    run(&mut second, "SET key value", QUEUED);
    run(&mut first, "CLIENT PAUSE 60000 WRITE", OK);
    send(&mut second, "EXEC");
    expect_silence(&mut second);
    run(&mut first, "MULTI", OK);
    run(&mut first, "GET key", QUEUED);
    run(&mut first, "EXEC", &[b"*1\r\n", NOTHING].concat());
    run(&mut first, "CLIENT UNPAUSE", OK);
    second.expect_reply(&[b"*1\r\n", OK].concat());
}

#[test]
fn a_transaction_that_pauses_goes_on_to_its_end() {
    let server = start_server();
    let [mut first, mut second] = connect(&server);
    run(&mut first, "MULTI", OK);
    run(&mut first, "CLIENT PAUSE 60000 WRITE", QUEUED);
    run(&mut first, "SET key value", QUEUED);
    run(&mut first, "EXEC", &[b"*2\r\n", OK, OK].concat());
    send(&mut second, "SET other value");
    expect_silence(&mut second);
    run(&mut first, "GET key", &bulk(b"value"));
    run(&mut first, "CLIENT UNPAUSE", OK);
    second.expect_reply(OK);
}

#[test]
fn nothing_changes_once_the_pause_is_answered() {
    let server = start_server();
    let mut first = server.connect("first: ");
    let mut writers: Vec<_> = (0..WRITERS)
        .map(|number| server.connect(&format!("writer {number}: ")))
        .collect();
    for round in 0..20 {
        for (number, writer) in writers.iter_mut().enumerate() {
            let keys = (0..500).map(|key| format!("{round}:{number}:{key}"));
            let lines = keys.map(|key| request(&[b"SET", key.as_bytes(), b"value"]));
            writer.send(&lines.collect::<Vec<_>>().concat());
        }
        run(&mut first, "CLIENT PAUSE 60000 WRITE", OK);
        let keys = |connection: &mut Connection| information(connection, "db0");
        run(&mut first, &format!("EXISTS {round}:none"), b":0\r\n");
        first.send(&request(&[b"DBSIZE"]));
        let before = receive_line(&mut first);
        sleep(Duration::from_millis(40));
        first.send(&request(&[b"DBSIZE"]));
        let after = receive_line(&mut first);
        assert_eq!(before, after, "{}", keys(&mut first));
        run(&mut first, "CLIENT UNPAUSE", OK);
        for writer in &mut writers {
            writer.expect_reply(&OK.repeat(500));
        }
    }
}

#[test]
fn keys_that_end_stay_uncounted_until_the_pause_is_over() {
    let server = start_server();
    let mut first = server.connect("first: ");
    run(&mut first, "SET key value PX 50", OK);
    run(&mut first, "CLIENT PAUSE 60000 WRITE", OK);
    sleep(QUIET);
    run(&mut first, "GET key", NOTHING);
    assert_eq!(information(&mut first, "expired_keys"), "0");
    run(&mut first, "DBSIZE", b":1\r\n");
    run(&mut first, "CLIENT UNPAUSE", OK);
    run(&mut first, "GET key", NOTHING);
    let deadline = Instant::now() + PATIENCE;
    while information(&mut first, "expired_keys") != "1" {
        assert!(Instant::now() < deadline, "the key is not removed");
        sleep(PAUSE);
    }
}

#[test]
fn information_about_the_pause() {
    let server = start_server();
    let mut first = server.connect("first: ");
    let mut expect = |lines: &[&str], reason: &str, actions: &str| {
        for line in lines {
            run(&mut first, line, OK);
        }
        assert_eq!(information(&mut first, "paused_reason"), reason);
        assert_eq!(information(&mut first, "paused_actions"), actions);
        let left = information(&mut first, "paused_timeout_milliseconds");
        let left = left.parse::<u64>().unwrap();
        assert_eq!(left > 50_000 && left <= 60_000, reason != "none", "{left}");
    };
    expect(&[], "none", "none");
    expect(&["CLIENT PAUSE 60000 WRITE"], "client_pause", "write");
    expect(&["CLIENT UNPAUSE"], "none", "none");
}

#[test]
fn wrong_words() {
    let server = start_server();
    let mut first = server.connect("first: ");
    let count: &[u8] = b"-ERR wrong number of arguments for 'client|pause' command\r\n";
    let number: &[u8] = b"-ERR timeout is not an integer or out of range\r\n";
    let lines = [
        ("CLIENT PAUSE", count),
        ("CLIENT PAUSE text", number),
        ("CLIENT PAUSE 1.5 WRITE", number),
        ("CLIENT PAUSE -1", b"-ERR timeout is negative\r\n"),
        (
            "CLIENT PAUSE 60000 BOTH",
            b"-ERR CLIENT PAUSE mode must be WRITE or ALL\r\n",
        ),
        ("SET key value", OK),
        ("CLIENT PAUSE 0", OK),
        ("SET key value", OK),
    ];
    for (line, reply) in lines {
        run(&mut first, line, reply);
    }
}
