use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, start_server};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const LARGE: usize = 1 << 20;
const WRITES: usize = 24;
const SCRIPT: &[u8] = b"return redis.call('SET', KEYS[1], ARGV[1])";

fn wait_until(mut is_met: impl FnMut() -> bool) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while !is_met() {
        assert!(Instant::now() < deadline, "it takes too long");
        sleep(PAUSE);
    }
}

fn start_with_a_replica_behind() -> ([OwnServer; 2], [Connection; 2]) {
    let servers = [start_server(), start_server()];
    let mut connections = [0, 1].map(|number| servers[number].connect(&format!("{number}: ")));
    let port = servers[0].port();
    let follow = format!("REPLICAOF 127.0.0.1 {port}");
    run(&mut connections[1], &follow, OK);
    run(&mut connections[0], "SET last 0", OK);
    connections[0].send(&request(&[b"WAIT", b"1", b"0"]));
    connections[0].expect_reply_within(b":1\r\n", LONGEST_WAIT);
    servers[1].pause();
    let text = vec![b'x'; LARGE];
    for number in 0..WRITES {
        let key = format!("key:{number}");
        connections[0].send(&request(&[b"SET", key.as_bytes(), &text]));
        connections[0].expect_reply(OK);
    }
    run(&mut connections[0], "SET last 1", OK);
    (servers, connections)
}

fn are_writes_held(connection: &mut Connection) -> bool {
    connection.send(&request(&[b"SET", b"other", b"1"]));
    connection.receive_for(PAUSE * 20).0.is_empty()
}

fn prepare_scripts(primary: &OwnServer) -> [Connection; 2] {
    let alone = primary.connect("script: ");
    let mut queued = primary.connect("script in a transaction: ");
    run(&mut queued, "MULTI", OK);
    queued.send(&request(&[b"EVAL", SCRIPT, b"1", b"last", b"2"]));
    queued.expect_reply(b"+QUEUED\r\n");
    [alone, queued]
}

fn expect_held([alone, queued]: &mut [Connection; 2]) {
    alone.send(&request(&[b"EVAL", SCRIPT, b"1", b"last", b"2"]));
    queued.send(&request(&[b"EXEC"]));
    alone.expect_nothing_more();
    queued.expect_nothing_more();
}

#[test]
fn a_script_writes_nothing_while_shutdown_waits() {
    let ([primary, replica], [_writer, mut reader]) = start_with_a_replica_behind();
    let mut scripts = prepare_scripts(&primary);
    let mut ending = primary.connect("ending: ");
    ending.send(&request(&[b"SHUTDOWN", b"NOSAVE"]));
    wait_until(|| are_writes_held(&mut primary.connect("held: ")));
    expect_held(&mut scripts);
    replica.go_on();
    wait_until(|| primary.ended().is_some());
    run(&mut reader, "GET last", &bulk(b"1"));
}

#[test]
fn a_script_runs_after_a_failover_was_aborted() {
    let ([primary, replica], [mut writer, _reader]) = start_with_a_replica_behind();
    let mut scripts = prepare_scripts(&primary);
    run(&mut writer, "FAILOVER", OK);
    wait_until(|| are_writes_held(&mut primary.connect("held: ")));
    expect_held(&mut scripts);
    run(&mut writer, "FAILOVER ABORT", OK);
    let [alone, queued] = &mut scripts;
    alone.expect_reply(OK);
    queued.expect_reply(b"*1\r\n+OK\r\n");
    replica.go_on();
}
