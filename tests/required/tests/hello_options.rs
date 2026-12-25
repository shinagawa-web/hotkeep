use support::{MISSING, exchange, get, on_connection, request};

const NOT_A_NUMBER: &[u8] = b"-ERR Protocol version is not an integer or out of range\r\n";
const UNSUPPORTED: &[u8] = b"-NOPROTO unsupported protocol version\r\n";

fn check(command: &[&[u8]], reply: &[u8]) {
    on_connection(|connection| {
        exchange(connection, &request(command), reply);
        get(connection, b"never-set", MISSING);
    });
}

#[test]
fn version_is_checked_first() {
    check(&[b"HELLO", b"three", b"text"], NOT_A_NUMBER);
    check(&[b"HELLO", b"", b"text"], NOT_A_NUMBER);
    check(&[b"HELLO", b"4", b"text"], UNSUPPORTED);
    check(&[b"HELLO", b"1", b"text", b"more"], UNSUPPORTED);
}

#[test]
fn unknown_option() {
    for version in [b"2", b"3"] {
        check(
            &[b"HELLO", version, b"text"],
            b"-ERR Syntax error in HELLO option 'text'\r\n",
        );
        check(
            &[b"hello", version, b"Text", b"more"],
            b"-ERR Syntax error in HELLO option 'Text'\r\n",
        );
    }
}

#[test]
fn empty_option() {
    check(
        &[b"HELLO", b"3", b""],
        b"-ERR Syntax error in HELLO option ''\r\n",
    );
}

#[test]
fn line_end_in_option() {
    check(
        &[b"HELLO", b"3", b"a\r\nb"],
        b"-ERR Syntax error in HELLO option 'a  b'\r\n",
    );
}
