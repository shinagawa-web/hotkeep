use support::connect;

fn check(request: &[u8], reply: &[u8]) {
    let mut connection = connect();
    connection.send(request);
    connection.expect_reply(reply);
    connection.expect_nothing_more();
}

#[test]
fn no_argument() {
    check(b"*1\r\n$4\r\nPING\r\n", b"+PONG\r\n");
}

#[test]
fn one_argument() {
    check(b"*2\r\n$4\r\nPING\r\n$5\r\nhello\r\n", b"$5\r\nhello\r\n");
}

#[test]
fn empty_argument() {
    check(b"*2\r\n$4\r\nPING\r\n$0\r\n\r\n", b"$0\r\n\r\n");
}

#[test]
fn argument_with_line_break_and_zero_byte() {
    check(
        b"*2\r\n$4\r\nPING\r\n$6\r\na\r\nb\0c\r\n",
        b"$6\r\na\r\nb\0c\r\n",
    );
}

#[test]
fn too_many_arguments() {
    check(
        b"*3\r\n$4\r\nPING\r\n$1\r\na\r\n$1\r\nb\r\n",
        b"-ERR wrong number of arguments for 'ping' command\r\n",
    );
}

#[test]
fn lower_case() {
    check(b"*1\r\n$4\r\nping\r\n", b"+PONG\r\n");
}

#[test]
fn mixed_case() {
    check(b"*1\r\n$4\r\nPiNg\r\n", b"+PONG\r\n");
}

#[test]
fn inline_no_argument() {
    check(b"PING\r\n", b"+PONG\r\n");
}

#[test]
fn inline_one_argument() {
    check(b"PING hello\r\n", b"$5\r\nhello\r\n");
}

#[test]
fn inline_too_many_arguments() {
    check(
        b"PING a b\r\n",
        b"-ERR wrong number of arguments for 'ping' command\r\n",
    );
}

#[test]
fn inline_mixed_case() {
    check(b"PiNg\r\n", b"+PONG\r\n");
}
