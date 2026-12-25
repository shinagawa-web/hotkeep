use support::{exchange, on_connection, request};

fn check(command: &[&[u8]], reply: &[&[u8]]) {
    on_connection(|connection| {
        exchange(connection, &request(command), &reply.concat());
    });
}

fn check_expire(option: &[u8], shown: &[u8]) {
    check(
        &[b"EXPIRE", b"never-set", b"100", option],
        &[b"-ERR Unsupported option ", shown, b"\r\n"],
    );
}

#[test]
fn hello_names_all_of_it() {
    for length in [128, 129, 200, 5000] {
        let option = vec![b'x'; length];
        check(
            &[b"HELLO", b"3", &option],
            &[b"-ERR Syntax error in HELLO option '", &option, b"'\r\n"],
        );
    }
}

#[test]
fn expire_names_all_of_it() {
    for length in [128, 129, 200, 5000] {
        let option = vec![b'x'; length];
        check_expire(&option, &option);
    }
}

#[test]
fn expire_drops_line_ends_at_the_end() {
    check_expire(b"1\n", b"1");
    check_expire(b"1\r\n\r\n", b"1");
    check_expire(b"a\r\nb\n", b"a  b");
    check_expire(b"\n", b"");
}

#[test]
fn expire_stops_at_a_zero_byte() {
    check_expire(b"a\0b", b"a");
}
