use support::{Connection, array, on_connection, request};

const NOT_A_SCORE: &[u8] = b"-ERR One or more scores can't be converted into double\r\n";

fn ask(connection: &mut Connection, words: &[&[u8]], expected: &[u8]) {
    connection.send(&request(words));
    let reply = connection.receive_exactly(expected.len());
    assert_eq!(
        reply.escape_ascii().to_string(),
        expected.escape_ascii().to_string()
    );
}

#[test]
fn a_number_ends_at_a_zero_byte() {
    on_connection(|connection| {
        ask(connection, &[b"RPUSH", b"zero-list", b"b", b"a"], b":2\r\n");
        let values: [&[u8]; 5] = [b"MSET", b"zero-wa", b"1\0", b"zero-wb", b"2\0xy"];
        ask(connection, &values, b"+OK\r\n");
        let by: [&[u8]; 4] = [b"SORT", b"zero-list", b"BY", b"zero-w*"];
        ask(connection, &by, &array(&["a", "b"]));
        ask(
            connection,
            &[b"RPUSH", b"zero-numbers", b"3", b"2\0xy"],
            b":2\r\n",
        );
        ask(
            connection,
            &[b"SORT", b"zero-numbers"],
            &array(&[&b"2\0xy"[..], b"3"]),
        );
    });
}

#[test]
fn a_zero_byte_without_a_number_is_refused() {
    on_connection(|connection| {
        for value in [&b"\x001"[..], b"x\0"] {
            ask(connection, &[b"DEL", b"zero-refused"], b":0\r\n");
            ask(connection, &[b"RPUSH", b"zero-refused", value], b":1\r\n");
            ask(connection, &[b"SORT", b"zero-refused"], NOT_A_SCORE);
            ask(connection, &[b"DEL", b"zero-refused"], b":1\r\n");
        }
    });
}

#[test]
fn texts_are_the_same_up_to_a_zero_byte() {
    on_connection(|connection| {
        let values: [&[u8]; 5] = [b"RPUSH", b"zero-texts", b"b\0z", b"b\0a", b"a"];
        ask(connection, &values, b":3\r\n");
        let sort: [&[u8]; 5] = [b"SORT", b"zero-texts", b"ALPHA", b"STORE", b"zero-stored"];
        ask(
            connection,
            &sort[..3],
            &array(&[&b"a"[..], b"b\0z", b"b\0a"]),
        );
        ask(connection, &sort, b":3\r\n");
        let range: [&[u8]; 4] = [b"LRANGE", b"zero-stored", b"0", b"-1"];
        ask(connection, &range, &array(&[&b"a"[..], b"b\0a", b"b\0z"]));
    });
}
