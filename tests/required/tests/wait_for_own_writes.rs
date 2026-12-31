use std::time::Duration;
use support::{Connection, OK, OwnServer, request, run, start_server};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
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

#[test]
fn only_the_writes_of_the_client_itself_count() {
    let ([primary, replica], [mut writer, _reader]) = start_with_a_replica_behind();
    let mut other = primary.connect("other: ");
    run(&mut other, "WAIT 1 100", b":1\r\n");
    run(&mut other, "GET missing", b"$-1\r\n");
    run(&mut other, "DEL missing", b":0\r\n");
    run(&mut other, "WAIT 1 100", b":1\r\n");
    run(&mut writer, "WAIT 1 100", b":0\r\n");
    run(&mut other, "SET own 1", OK);
    run(&mut other, "WAIT 1 100", b":0\r\n");
    replica.go_on();
    other.send(&request(&[b"WAIT", b"1", b"0"]));
    other.expect_reply_within(b":1\r\n", LONGEST_WAIT);
}
