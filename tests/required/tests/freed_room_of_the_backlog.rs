use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const TEXT: usize = 1 << 20;
/// More than the sockets between the server and the replica hold.
const TEXTS: usize = 40;
const MUCH: usize = 20 << 20;

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim().to_string()
}

fn read_backlog(connection: &mut Connection) -> usize {
    connection.send(&request(&[b"MEMORY", b"STATS"]));
    while read_line(connection) != "replication.backlog" {}
    let size = read_line(connection);
    connection.send(&request(&[b"ECHO", b"the end"]));
    while read_line(connection) != "the end" {}
    size.strip_prefix(':').unwrap().parse().unwrap()
}

#[test]
fn the_room_for_a_slow_replica_is_freed_after_it_left() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "CONFIG SET repl-backlog-size 20000", OK);
    let mut replica = server.connect("replica: ");
    replica.send(b"PSYNC ? -1\r\n");
    while !read_line(&mut replica).starts_with("+FULLRESYNC ") {}
    let mut line = String::new();
    while line.is_empty() {
        line = read_line(&mut replica);
    }
    replica.receive_exactly(line[1..].parse().unwrap());
    replica.send(&request(&[b"REPLCONF", b"ACK", b"0"]));
    let text = vec![b'x'; TEXT];
    for _ in 0..TEXTS {
        connection.send(&request(&[b"SET", b"key", &text]));
        connection.expect_reply(OK);
    }
    drop(replica);
    let deadline = Instant::now() + LIMIT;
    while read_backlog(&mut connection) > MUCH {
        assert!(Instant::now() < deadline, "the room is not freed");
        run(&mut connection, "SET key 1", OK);
        sleep(PAUSE);
    }
}
