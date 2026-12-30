use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, OwnServer, run, start_server_with};

const NO_KEY: &[u8] = b"-ERR no such key\r\n";

fn start_with_ended() -> (OwnServer, Connection) {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let mut connection = server.connect("");
    run(&mut connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    run(&mut connection, "SET ended value PX 20", OK);
    sleep(Duration::from_millis(40));
    (server, connection)
}

#[test]
fn debug_object_finds_an_ended_key_that_was_not_read() {
    let (_server, mut connection) = start_with_ended();
    connection.send(b"DEBUG OBJECT ended\r\n");
    assert_eq!(connection.receive_exactly(7), b"+Value ");
}

#[test]
fn debug_object_does_not_find_a_missing_key() {
    let (_server, mut connection) = start_with_ended();
    run(&mut connection, "DEBUG OBJECT missing", NO_KEY);
}
