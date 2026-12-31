use support::{check, exchange, on_connection, request};

const NOTHING: &[u8] = b"*2\r\n$1\r\n0\r\n*0\r\n";
const BAD_CURSOR: &[u8] = b"-ERR invalid cursor\r\n";

fn expect_scans(cursors: &[&[u8]], reply: &[u8]) {
    on_connection(|connection| {
        for name in [b"HSCAN", b"SSCAN", b"ZSCAN"] {
            for cursor in cursors {
                let scan = request(&[name, b"signed_cursors:none", cursor]);
                exchange(connection, &scan, reply);
            }
        }
    });
}

#[test]
fn takes_negative_cursors_that_are_not_plain() {
    let cursors: [&[u8]; 5] = [b"-01", b" -1", b"\t-20", b"-009", b"-09223372036854775808"];
    expect_scans(&cursors, NOTHING);
    expect_scans(&[b"-1", b"-20", b"-9223372036854775808"], BAD_CURSOR);
}

#[test]
fn takes_such_a_cursor_in_a_script() {
    check(&[(
        "EVAL return{redis.call('SSCAN',KEYS[1],'-01','NX','EXAT')} 1 signed_cursors:none",
        b"*1\r\n*2\r\n$1\r\n0\r\n*0\r\n",
    )]);
}

#[test]
fn reads_the_options_of_scan_after_such_a_cursor() {
    check(&[(
        "SCAN -01 COUNT text",
        b"-ERR value is not an integer or out of range\r\n",
    )]);
}
