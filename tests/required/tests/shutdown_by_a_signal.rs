use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, start_server};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const LARGE: usize = 1 << 20;
const WRITES: usize = 24;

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

fn find_id(connection: &mut Connection) -> String {
    let text = ask(connection, "INFO server");
    let mut lines = text.lines();
    let id = lines.find_map(|line| line.strip_prefix("process_id:"));
    id.unwrap().into()
}

fn terminate(id: &str) {
    let mut shell = Command::new("sh");
    let sent = shell.args(["-c", "kill -TERM \"$0\"", id]).status();
    assert!(sent.unwrap().success());
}

fn wait_for_end(server: &OwnServer) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while server.ended().is_none() {
        assert!(Instant::now() < deadline, "the server does not end");
        sleep(PAUSE);
    }
    assert!(server.ended().unwrap().success());
}

fn abort(connection: &mut Connection) {
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        connection.send(&request(&[b"SHUTDOWN", b"ABORT"]));
        if connection.receive_exactly(1) == b"+" {
            return connection.expect_reply(b"OK\r\n");
        }
        connection.expect_reply(b"ERR No shutdown in progress.\r\n");
        assert!(Instant::now() < deadline, "the signal is not noticed");
        sleep(PAUSE);
    }
}

#[test]
fn a_replica_that_is_behind_gets_all_writes_before_a_signal_ends_the_server() {
    let [primary, replica] = [start_server(), start_server()];
    let [mut writer, mut reader] = [primary.connect("writer: "), replica.connect("reader: ")];
    let port = primary.port();
    run(&mut reader, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
    run(&mut writer, "SET last 0", OK);
    writer.send(&request(&[b"WAIT", b"1", b"0"]));
    writer.expect_reply_within(b":1\r\n", LONGEST_WAIT);
    replica.pause();
    let text = vec![b'x'; LARGE];
    for number in 0..WRITES {
        let key = format!("key:{number}");
        writer.send(&request(&[b"SET", key.as_bytes(), &text]));
        writer.expect_reply(OK);
    }
    run(&mut writer, "SET last 1", OK);
    let id = find_id(&mut writer);
    terminate(&id);
    abort(&mut writer);
    run(&mut writer, "SET last 2", OK);
    terminate(&id);
    sleep(Duration::from_millis(500));
    assert!(primary.ended().is_none());
    replica.go_on();
    wait_for_end(&primary);
    run(&mut reader, "GET last", &bulk(b"2"));
    run(&mut reader, "DBSIZE", b":25\r\n");
}
