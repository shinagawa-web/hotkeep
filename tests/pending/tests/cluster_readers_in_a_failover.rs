use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_cluster_with_replicas};

const LONGEST_WAIT: Duration = Duration::from_secs(15);
const STREAM_SLOT: u16 = 1386;
const LIST_SLOT: u16 = 12291;
const PAUSE: Duration = Duration::from_millis(10);

fn wait_for(connection: &mut Connection, section: &[u8], part: &str) {
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        connection.send(&request(&[b"INFO", section]));
        let mut length = Vec::new();
        while !length.ends_with(b"\r\n") {
            length.extend(connection.receive_exactly(1));
        }
        let length = str::from_utf8(&length[1..]).unwrap().trim_end();
        let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
        if String::from_utf8(text).unwrap().contains(part) {
            return;
        }
        assert!(Instant::now() < deadline, "{part} takes too long");
        sleep(PAUSE);
    }
}

fn wait_with(server: &OwnServer, is_reading: bool, line: &str) -> Connection {
    let mut connection = server.connect(line);
    if is_reading {
        run(&mut connection, "READONLY", OK);
    }
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    connection
}

#[test]
fn readers_of_streams_wait_on_after_a_failover() {
    let servers = start_cluster_with_replicas(1, &[0]);
    let [mut old, mut new] = [0, 1].map(|number| servers[number].connect("asks: "));
    let read = "XREAD BLOCK 0 STREAMS stream 0-0";
    let mut reader = wait_with(&servers[0], true, read);
    let mut others = [(false, read), (true, "BLPOP list 0")]
        .map(|(is_reading, line)| wait_with(&servers[0], is_reading, line));
    wait_for(&mut old, b"clients", "blocked_clients:3\r\n");
    run(&mut new, "CLUSTER FAILOVER", OK);
    let port = servers[1].port();
    for (other, slot) in others.iter_mut().zip([STREAM_SLOT, LIST_SLOT]) {
        let moved = format!("-MOVED {slot} 127.0.0.1:{port}\r\n");
        other.expect_reply_within(moved.as_bytes(), LONGEST_WAIT);
    }
    wait_for(&mut old, b"replication", "master_link_status:up");
    wait_for(&mut old, b"clients", "blocked_clients:1\r\n");
    run(&mut new, "XADD stream 1-1 name value", b"$3\r\n1-1\r\n");
    let entry = b"*1\r\n*2\r\n$6\r\nstream\r\n*1\r\n*2\r\n$3\r\n1-1\r\n\
        *2\r\n$4\r\nname\r\n$5\r\nvalue\r\n";
    reader.expect_reply_within(entry, LONGEST_WAIT);
}
