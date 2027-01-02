use std::time::{Duration, Instant};

use support::{Connection, MISSING, OK, OwnServer, run, start_cluster};

const SLOT: &str = "5061";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const COUNT: &str = "CLUSTER COUNTKEYSINSLOT 5061";
const FLUSH: &str = "CLUSTER FLUSHSLOT 5061";
const BAD_SLOT: &[u8] = b"-ERR Invalid or out of range slot\r\n";
const ONLY_READS: &[u8] =
    b"-ERR Write commands are not allowed from read-only scripts. script: on @user_script:1.\r\n";
const LONGEST_WAIT: Duration = Duration::from_secs(10);

fn start() -> (OwnServer, Connection) {
    let server = start_cluster(1).remove(0);
    let connection = server.connect("first: ");
    (server, connection)
}

fn fill(connection: &mut Connection) {
    run(connection, "SET bar value", OK);
    run(connection, "SET foo value", OK);
    run(connection, "RPUSH {bar}list a b", b":2\r\n");
    run(connection, "SET {bar}ends value EX 1000", OK);
    run(connection, COUNT, b":3\r\n");
}

fn script(connection: &mut Connection, name: &str, slot: &str, reply: &[u8]) {
    let text = "return redis.call('CLUSTER','FLUSHSLOT',ARGV[1])";
    let words = [name, text, "0", slot].map(str::as_bytes);
    support::exchange(connection, &support::request(&words), reply);
}

fn wait_until_blocked(connection: &mut Connection) {
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        connection.send(&support::request(&[b"INFO", b"clients"]));
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n") {
            head.extend(connection.receive_exactly(1));
        }
        let length = String::from_utf8_lossy(&head[1..head.len() - 2]).into_owned();
        let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
        if String::from_utf8_lossy(&text).contains("blocked_clients:1\r\n") {
            return;
        }
        assert!(Instant::now() < deadline, "no client is blocked");
    }
}

#[test]
fn all_keys_of_the_slot_are_removed_and_no_others() {
    let (_server, mut connection) = start();
    for line in [
        FLUSH,
        "CLUSTER FLUSHSLOT 5061 SYNC",
        "CLUSTER FLUSHSLOT 5061 ASYNC",
        "cluster flushslot 5061 async",
    ] {
        fill(&mut connection);
        run(&mut connection, line, OK);
        run(&mut connection, COUNT, b":0\r\n");
        run(&mut connection, "GET bar", MISSING);
        run(&mut connection, "DBSIZE", b":1\r\n");
        run(&mut connection, line, OK);
    }
}

#[test]
fn many_keys_are_removed() {
    let (_server, mut connection) = start();
    for number in 0..1000 {
        run(&mut connection, &format!("SET {{bar}}{number} value"), OK);
    }
    run(&mut connection, COUNT, b":1000\r\n");
    run(&mut connection, FLUSH, OK);
    run(&mut connection, COUNT, b":0\r\n");
}

#[test]
fn wrong_words_change_nothing() {
    let (_server, mut connection) = start();
    fill(&mut connection);
    let length = b"-ERR wrong number of arguments for 'cluster|flushslot' command\r\n";
    run(&mut connection, "CLUSTER FLUSHSLOT", length);
    for slot in ["x", "-1", "16384", "1.5", "05061", "99999999999999999999"] {
        run(
            &mut connection,
            &format!("CLUSTER FLUSHSLOT {slot}"),
            BAD_SLOT,
        );
        let line = format!("CLUSTER FLUSHSLOT {slot} NOPE");
        run(&mut connection, &line, BAD_SLOT);
    }
    let error = b"-ERR syntax error\r\n";
    run(&mut connection, "CLUSTER FLUSHSLOT 5061 NOPE", error);
    for word in ["FLUSHSLOT", "flushSlot"] {
        let error = format!(
            "-ERR unknown subcommand or wrong number of arguments for '{word}'. \
            Try CLUSTER HELP.\r\n"
        );
        let line = format!("CLUSTER {word} 5061 SYNC ASYNC");
        run(&mut connection, &line, error.as_bytes());
    }
    run(&mut connection, COUNT, b":3\r\n");
}

#[test]
fn a_slot_of_another_server_is_empty_already() {
    let servers = start_cluster(2);
    let [mut first, mut second] = [0, 1].map(|number| servers[number].connect("server: "));
    run(&mut first, "SET bar value", OK);
    run(&mut second, FLUSH, OK);
    run(&mut first, COUNT, b":1\r\n");
    run(&mut first, "CLUSTER DELSLOTS 1", OK);
    run(&mut first, "CLUSTER FLUSHSLOT 1", OK);
}

#[test]
fn inside_of_a_transaction() {
    let (_server, mut connection) = start();
    fill(&mut connection);
    run(&mut connection, "MULTI", OK);
    for line in ["CLUSTER FLUSHSLOT x", COUNT, FLUSH, COUNT, "SET bar new"] {
        run(&mut connection, line, QUEUED);
    }
    let replies = b"*5\r\n-ERR Invalid or out of range slot\r\n:3\r\n+OK\r\n:0\r\n+OK\r\n";
    run(&mut connection, "EXEC", replies);
    run(&mut connection, COUNT, b":1\r\n");
}

#[test]
fn a_watched_key_that_was_there_counts_as_changed() {
    let (server, mut connection) = start();
    let mut watcher = server.connect("watcher: ");
    for (key, reply) in [
        ("bar", &b"*-1\r\n"[..]),
        ("{bar}none", b"*1\r\n+PONG\r\n"),
        ("foo", b"*1\r\n+PONG\r\n"),
    ] {
        run(&mut connection, "SET bar value", OK);
        run(&mut connection, "SET foo value", OK);
        run(&mut watcher, &format!("WATCH {key}"), OK);
        run(&mut connection, FLUSH, OK);
        run(&mut watcher, "MULTI", OK);
        run(&mut watcher, "PING", QUEUED);
        run(&mut watcher, "EXEC", reply);
    }
}

#[test]
fn each_key_is_told_as_deleted() {
    let (server, mut connection) = start();
    let mut listener = server.connect("listener: ");
    run(&mut connection, "CONFIG SET notify-keyspace-events KEA", OK);
    for key in ["{bar}1", "{bar}2", "foo"] {
        run(&mut connection, &format!("SET {key} value"), OK);
    }
    let reply = b"*3\r\n$9\r\nsubscribe\r\n$18\r\n__keyevent@0__:del\r\n:1\r\n";
    run(&mut listener, "SUBSCRIBE __keyevent@0__:del", reply);
    run(&mut connection, FLUSH, OK);
    let messages = ["{bar}1", "{bar}2"].map(|key| {
        let message = ["message", "__keyevent@0__:del", key];
        support::array(&message)
    });
    let received = listener.receive_exactly(messages.concat().len());
    let mut received: Vec<_> = received.chunks(messages[0].len()).collect();
    received.sort();
    assert_eq!(received, messages);
    listener.expect_nothing_more();
}

#[test]
fn a_reader_of_a_group_learns_that_its_stream_is_gone() {
    let (server, mut connection) = start();
    let mut reader = server.connect("reader: ");
    run(
        &mut connection,
        "XGROUP CREATE {bar}stream group $ MKSTREAM",
        OK,
    );
    let line = "XREADGROUP GROUP group one BLOCK 0 STREAMS {bar}stream >";
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    reader.send(&support::request(&words));
    wait_until_blocked(&mut connection);
    run(&mut connection, FLUSH, OK);
    reader.expect_reply(
        b"-NOGROUP No such key '{bar}stream' or consumer group 'group' in XREADGROUP with \
        GROUP option\r\n",
    );
}

#[test]
fn scripts_that_may_write_can_flush_a_slot() {
    let (_server, mut connection) = start();
    fill(&mut connection);
    script(&mut connection, "EVAL_RO", SLOT, ONLY_READS);
    run(&mut connection, COUNT, b":3\r\n");
    script(&mut connection, "EVAL", SLOT, OK);
    run(&mut connection, COUNT, b":0\r\n");
}

#[test]
fn it_waits_while_writes_are_paused() {
    let (_server, mut connection) = start();
    fill(&mut connection);
    let start = Instant::now();
    run(&mut connection, "CLIENT PAUSE 200 WRITE", OK);
    run(&mut connection, FLUSH, OK);
    assert!(start.elapsed() >= Duration::from_millis(200));
    run(&mut connection, COUNT, b":0\r\n");
}
