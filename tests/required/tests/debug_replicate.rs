use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, request, run, start_server_with};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const QUEUED: &[u8] = b"+QUEUED\r\n";

fn start() -> (OwnServer, Connection) {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let connection = server.connect("");
    (server, connection)
}

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let line = receive_line(connection);
    match line.strip_prefix('$').map(|length| length.parse::<usize>()) {
        Some(Ok(length)) => {
            let text = connection.receive_exactly(length + 2);
            String::from_utf8(text).unwrap().trim_end().into()
        }
        _ => line,
    }
}

fn wait_for(connection: &mut Connection, line: &str, part: &str) {
    let deadline = Instant::now() + PATIENCE;
    while !ask(connection, line).contains(part) {
        assert!(Instant::now() < deadline, "{line} does not show {part}");
        sleep(PAUSE);
    }
}

fn start_pair() -> ([OwnServer; 2], [Connection; 2]) {
    let (primary, writer) = start();
    let (replica, mut reader) = start();
    let line = format!("REPLICAOF 127.0.0.1 {}", primary.port());
    run(&mut reader, &line, OK);
    wait_for(&mut reader, "INFO replication", "master_link_status:up");
    ([primary, replica], [writer, reader])
}

#[test]
fn only_the_replica_runs_the_command() {
    let (_servers, [mut primary, mut replica]) = start_pair();
    run(&mut primary, "SET both 1", OK);
    run(&mut primary, "DEBUG REPLICATE set both 2", OK);
    run(&mut primary, "DEBUG REPLICATE RPUSH list a b", OK);
    run(&mut primary, "SET last done", OK);
    wait_for(&mut replica, "GET last", "done");
    run(&mut primary, "MGET both list", b"*2\r\n$1\r\n1\r\n$-1\r\n");
    run(&mut replica, "GET both", b"$1\r\n2\r\n");
    run(&mut replica, "LLEN list", b":2\r\n");
}

#[test]
fn a_transaction_sends_it_too() {
    let (_servers, [mut primary, mut replica]) = start_pair();
    run(&mut primary, "MULTI", OK);
    run(&mut primary, "DEBUG REPLICATE SET a 2", QUEUED);
    run(&mut primary, "SET b 1", QUEUED);
    run(&mut primary, "EXEC", b"*2\r\n+OK\r\n+OK\r\n");
    run(&mut primary, "SET last done", OK);
    wait_for(&mut replica, "GET last", "done");
    run(&mut replica, "MGET a b", b"*2\r\n$1\r\n2\r\n$1\r\n1\r\n");
    run(&mut primary, "EXISTS a", b":0\r\n");
}

#[test]
fn nothing_changes_without_a_replica() {
    let (_server, mut connection) = start();
    run(&mut connection, "DEBUG REPLICATE SET key 1", OK);
    run(&mut connection, "GET key", MISSING);
}
