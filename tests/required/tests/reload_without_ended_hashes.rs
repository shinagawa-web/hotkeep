use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, OwnServer, run, start_server_with};

fn start_with_ended_fields() -> (OwnServer, Connection) {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let mut connection = server.connect("");
    for (line, reply) in [
        ("DEBUG SET-ACTIVE-EXPIRE 0", OK),
        ("HSETEX ended PX 20 FIELDS 2 a 1 b 2", b":1\r\n"),
        ("HSET partly a 1 b 2", b":2\r\n"),
        ("HPEXPIRE partly 20 FIELDS 1 a", b"*1\r\n:1\r\n"),
    ] {
        run(&mut connection, line, reply);
    }
    sleep(Duration::from_millis(40));
    (server, connection)
}

#[test]
fn a_hash_without_fields_that_last_is_not_loaded() {
    let (_server, mut connection) = start_with_ended_fields();
    run(&mut connection, "SAVE", OK);
    run(&mut connection, "FLUSHALL", OK);
    run(&mut connection, "DEBUG RELOAD NOSAVE", OK);
    run(&mut connection, "EXISTS ended", b":0\r\n");
    run(&mut connection, "HLEN ended", b":0\r\n");
}

#[test]
fn a_field_that_lasts_is_loaded() {
    let (_server, mut connection) = start_with_ended_fields();
    run(&mut connection, "DEBUG RELOAD", OK);
    run(&mut connection, "DBSIZE", b":1\r\n");
    run(
        &mut connection,
        "HMGET partly a b",
        b"*2\r\n$-1\r\n$1\r\n2\r\n",
    );
}
