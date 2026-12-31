use support::{Connection, MISSING, OK, free_port, run, start_server_with};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const READ_ONLY: &[u8] = b"-EXECABORT Transaction discarded because of: \
    READONLY You can't write against a read only replica.\r\n";

fn follow_nobody_there(connection: &mut Connection) {
    let line = format!("REPLICAOF 127.0.0.1 {}", free_port().unwrap());
    run(connection, &line, OK);
}

fn queue(connection: &mut Connection) {
    run(connection, "MULTI", OK);
    run(connection, "INCR number", QUEUED);
}

#[test]
fn a_queued_write_is_refused_as_read_only() {
    let server = start_server_with(&[], &[]);
    let [mut first, mut second] = ["first: ", "second: "].map(|name| server.connect(name));
    queue(&mut first);
    follow_nobody_there(&mut second);
    run(&mut first, "EXEC", READ_ONLY);
    run(&mut first, "GET number", MISSING);
}

#[test]
fn a_changed_key_comes_before_the_refusal() {
    let server = start_server_with(&[], &[]);
    let [mut first, mut second] = ["first: ", "second: "].map(|name| server.connect(name));
    run(&mut first, "WATCH watched", OK);
    queue(&mut first);
    run(&mut second, "SET watched 1", OK);
    follow_nobody_there(&mut second);
    run(&mut first, "EXEC", b"*-1\r\n");
    run(&mut first, "GET number", MISSING);
}
