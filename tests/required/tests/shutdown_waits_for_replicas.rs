use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, start_server};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const LARGE: usize = 1 << 20;
const WRITES: usize = 24;
const ABORTED: &[u8] = b"-ERR Errors trying to SHUTDOWN. Check logs.\r\n";

fn wait_until(mut is_met: impl FnMut() -> bool) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while !is_met() {
        assert!(Instant::now() < deadline, "it takes too long");
        sleep(PAUSE);
    }
}

fn start() -> ([OwnServer; 2], [Connection; 2]) {
    let servers = [start_server(), start_server()];
    let mut connections = [0, 1].map(|number| servers[number].connect(&format!("{number}: ")));
    let port = servers[0].port();
    run(
        &mut connections[1],
        &format!("REPLICAOF 127.0.0.1 {port}"),
        OK,
    );
    run(&mut connections[0], "SET last 0", OK);
    connections[0].send(&request(&[b"WAIT", b"1", b"0"]));
    connections[0].expect_reply_within(b":1\r\n", LONGEST_WAIT);
    (servers, connections)
}

fn write_behind(replica: &OwnServer, primary: &mut Connection) {
    replica.pause();
    let text = vec![b'x'; LARGE];
    for number in 0..WRITES {
        let key = format!("key:{number}");
        primary.send(&request(&[b"SET", key.as_bytes(), &text]));
        primary.expect_reply(OK);
    }
    run(primary, "SET last 1", OK);
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&length[1..]).unwrap().trim_end();
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap().trim_end().into()
}

fn count_waiting(connection: &mut Connection) -> usize {
    let clients = ask(connection, "CLIENT LIST");
    let waiting = clients.lines().filter(|line| line.contains(" flags=b "));
    waiting.count()
}

#[test]
fn a_replica_that_is_behind_gets_all_writes_before_the_end() {
    let ([primary, replica], [mut writer, mut reader]) = start();
    write_behind(&replica, &mut writer);
    let mut ending = primary.connect("ending: ");
    ending.send(&request(&[b"SHUTDOWN"]));
    wait_until(|| count_waiting(&mut writer) == 1);
    writer.send(&request(&[b"SET", b"last", b"2"]));
    writer.expect_nothing_more();
    assert!(primary.ended().is_none());
    replica.go_on();
    wait_until(|| primary.ended().is_some());
    assert!(primary.ended().unwrap().success());
    run(&mut reader, "GET last", &bulk(b"1"));
    run(&mut reader, "DBSIZE", b":25\r\n");
}

#[test]
fn abort_ends_the_wait_and_now_does_not_wait() {
    let ([primary, replica], [mut writer, _reader]) = start();
    write_behind(&replica, &mut writer);
    let mut endings = [1, 2].map(|number| primary.connect(&format!("ending {number}: ")));
    for ending in &mut endings {
        ending.send(&request(&[b"SHUTDOWN", b"NOSAVE"]));
    }
    wait_until(|| count_waiting(&mut writer) == 2);
    run(&mut writer, "SHUTDOWN ABORT", OK);
    for ending in &mut endings {
        ending.expect_reply(ABORTED);
    }
    run(
        &mut writer,
        "SHUTDOWN ABORT",
        b"-ERR No shutdown in progress.\r\n",
    );
    run(&mut writer, "SET last 2", OK);
    let start = Instant::now();
    writer.send(&request(&[b"SHUTDOWN", b"NOW"]));
    wait_until(|| primary.ended().is_some());
    assert!(start.elapsed() < Duration::from_secs(8));
    replica.go_on();
}

#[test]
fn the_wait_ends_after_the_time_of_the_setting() {
    let ([primary, replica], [mut writer, _reader]) = start();
    run(&mut writer, "CONFIG SET shutdown-timeout 2", OK);
    write_behind(&replica, &mut writer);
    let start = Instant::now();
    writer.send(&request(&[b"SHUTDOWN", b"FORCE"]));
    wait_until(|| primary.ended().is_some());
    assert!(start.elapsed() > Duration::from_millis(1500));
    assert!(start.elapsed() < Duration::from_secs(8));
    replica.go_on();
}
