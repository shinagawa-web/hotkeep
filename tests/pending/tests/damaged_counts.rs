use support::{Connection, on_connection, request, run};

const DAMAGED: &[u8] = b"-INVALIDOBJ Corrupted HLL object detected\r\n";
const NO_COUNT: &[u8] = b"-WRONGTYPE Key is not a valid HyperLogLog string value.\r\n";

fn damage(connection: &mut Connection, key: &str, start: &str, bytes: &[u8]) {
    connection.send(&request(&[
        b"SETRANGE",
        key.as_bytes(),
        start.as_bytes(),
        bytes,
    ]));
    assert_eq!(connection.receive_exactly(1), b":");
    while connection.receive_exactly(1) != b"\n" {}
}

#[test]
fn pfcount_of_damaged_registers() {
    on_connection(|connection| {
        run(connection, "PFADD count a b", b":1\r\n");
        damage(connection, "count", "20", b"xxxx");
        run(connection, "PFCOUNT count", DAMAGED);
        run(connection, "PFCOUNT count count-missing", DAMAGED);
    });
}

#[test]
fn pfmerge_of_damaged_registers() {
    on_connection(|connection| {
        run(connection, "PFADD merge a b", b":1\r\n");
        damage(connection, "merge", "20", b"xxxx");
        run(connection, "PFMERGE merge-to merge", DAMAGED);
        run(connection, "EXISTS merge-to", b":0\r\n");
    });
}

#[test]
fn a_changed_encoding() {
    on_connection(|connection| {
        run(connection, "PFADD encoding a b c", b":1\r\n");
        damage(connection, "encoding", "4", b"\0");
        run(connection, "PFCOUNT encoding", NO_COUNT);
        run(connection, "PFADD encoding d", NO_COUNT);
        run(connection, "PFMERGE encoding-to encoding", NO_COUNT);
    });
}
