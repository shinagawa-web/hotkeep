use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_server};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const LARGE: usize = 1 << 20;
const WRITES: usize = 24;

fn start_with_a_replica_behind() -> ([OwnServer; 2], [Connection; 2]) {
    let servers = [start_server(), start_server()];
    let mut connections = [0, 1].map(|number| servers[number].connect(&format!("{number}: ")));
    let port = servers[0].port();
    let follow = format!("REPLICAOF 127.0.0.1 {port}");
    run(&mut connections[1], &follow, OK);
    run(&mut connections[0], "PFADD counted a b c", b":1\r\n");
    connections[0].send(&request(&[b"WAIT", b"1", b"0"]));
    connections[0].expect_reply_within(b":1\r\n", LONGEST_WAIT);
    servers[1].pause();
    let text = vec![b'x'; LARGE];
    for number in 0..WRITES {
        let key = format!("key:{number}");
        connections[0].send(&request(&[b"SET", key.as_bytes(), &text]));
        connections[0].expect_reply(OK);
    }
    (servers, connections)
}

fn are_writes_held(primary: &OwnServer) -> bool {
    let mut connection = primary.connect("held: ");
    connection.send(&request(&[b"SET", b"other", b"1"]));
    connection.receive_for(PAUSE * 20).0.is_empty()
}

#[test]
fn messages_and_counts_wait_until_a_failover_was_aborted() {
    let ([primary, replica], [mut writer, _reader]) = start_with_a_replica_behind();
    let requests = [
        "PUBLISH channel text",
        "SPUBLISH channel text",
        "PFCOUNT counted",
    ];
    let mut waiting = requests.map(|line| (line, primary.connect(line)));
    run(&mut writer, "FAILOVER", OK);
    let deadline = Instant::now() + LONGEST_WAIT;
    while !are_writes_held(&primary) {
        assert!(Instant::now() < deadline, "it takes too long");
        sleep(PAUSE);
    }
    for (line, connection) in &mut waiting {
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        connection.send(&request(&words));
        connection.expect_nothing_more();
    }
    run(&mut writer, "FAILOVER ABORT", OK);
    for ((_, connection), reply) in waiting.iter_mut().zip([b":0\r\n", b":0\r\n", b":3\r\n"]) {
        connection.expect_reply(reply);
    }
    replica.go_on();
}
