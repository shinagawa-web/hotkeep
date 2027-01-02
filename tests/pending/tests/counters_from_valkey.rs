use support::{OK, on_connection, run, set};

const WITH_A: &[u8] = b"HYLL\x01\0\0\0\0\0\0\0\0\0\0\x80q\xa6\x84NW";

#[test]
fn a_counter_of_valkey_is_merged_with_a_new_one() {
    on_connection(|connection| {
        set(connection, b"moved", WITH_A);
        run(connection, "PFADD new a b", b":1\r\n");
        run(connection, "PFMERGE merged moved new", OK);
        run(connection, "PFCOUNT merged", b":2\r\n");
    });
}

#[test]
fn a_counter_of_valkey_is_counted_with_a_new_one() {
    on_connection(|connection| {
        set(connection, b"counted", WITH_A);
        run(connection, "PFADD another a b", b":1\r\n");
        run(connection, "PFCOUNT counted another", b":2\r\n");
    });
}
