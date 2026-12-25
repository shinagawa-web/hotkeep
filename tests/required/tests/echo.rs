use support::{bulk, exchange, on_connection, request};

const COUNT_ERROR: &[u8] = b"-ERR wrong number of arguments for 'echo' command\r\n";

fn check(request: &[u8], reply: &[u8]) {
    on_connection(|connection| {
        exchange(connection, request, reply);
        exchange(connection, b"*1\r\n$4\r\nPING\r\n", b"+PONG\r\n");
    });
}

fn check_echo(argument: &[u8]) {
    check(&request(&[b"ECHO", argument]), &bulk(argument));
}

#[test]
fn one_argument() {
    check(b"*2\r\n$4\r\nECHO\r\n$5\r\nhello\r\n", b"$5\r\nhello\r\n");
}

#[test]
fn empty_argument() {
    check(b"*2\r\n$4\r\nECHO\r\n$0\r\n\r\n", b"$0\r\n\r\n");
}

#[test]
fn argument_with_upper_case_and_spaces() {
    check_echo(b" Hello  World ");
}

#[test]
fn argument_with_every_byte() {
    let argument: Vec<u8> = (0..=255).chain(*b"\r\n").collect();
    check_echo(&argument);
}

#[test]
fn argument_like_reply() {
    check_echo(b"$-1\r\n");
}

#[test]
fn argument_like_request() {
    check_echo(b"*1\r\n$4\r\nPING\r\n");
}

#[test]
fn large_argument() {
    let argument: Vec<u8> = (0..=250).cycle().take(1024 * 1024 + 1).collect();
    check_echo(&argument);
}

#[test]
fn no_argument() {
    check(b"*1\r\n$4\r\nECHO\r\n", COUNT_ERROR);
}

#[test]
fn too_many_arguments() {
    check(&request(&[b"ECHO", b"one", b"two"]), COUNT_ERROR);
}

#[test]
fn lower_case() {
    check(&request(&[b"echo", b"hello"]), b"$5\r\nhello\r\n");
}

#[test]
fn mixed_case() {
    check(&request(&[b"eChO", b"hello"]), b"$5\r\nhello\r\n");
}

#[test]
fn wrong_count_in_mixed_case() {
    check(&request(&[b"eChO"]), COUNT_ERROR);
}

#[test]
fn inline() {
    on_connection(|connection| {
        exchange(connection, b"ECHO hello\r\n", b"$5\r\nhello\r\n");
        exchange(connection, b"echo Hello\r\n", b"$5\r\nHello\r\n");
        exchange(connection, b"EcHo hello\n", b"$5\r\nhello\r\n");
    });
}

#[test]
fn inline_with_quotes() {
    on_connection(|connection| {
        exchange(connection, b"ECHO \"\"\r\n", b"$0\r\n\r\n");
        exchange(connection, b"ECHO 'one two'\r\n", b"$7\r\none two\r\n");
        exchange(connection, b"ECHO \"\\x00\\xff\"\r\n", b"$2\r\n\0\xff\r\n");
    });
}

#[test]
fn inline_wrong_count() {
    on_connection(|connection| {
        exchange(connection, b"ECHO\r\n", COUNT_ERROR);
        exchange(connection, b"ECHO one two\r\n", COUNT_ERROR);
    });
}

#[test]
fn pipeline() {
    let requests = [
        request(&[b"ECHO", b"one"]),
        request(&[b"ECHO"]),
        request(&[b"ECHO", b""]),
        b"ECHO two\r\n".to_vec(),
        request(&[b"PING"]),
        request(&[b"ECHO", b"a\r\nb"]),
    ];
    let replies = [
        b"$3\r\none\r\n",
        COUNT_ERROR,
        b"$0\r\n\r\n",
        b"$3\r\ntwo\r\n",
        b"+PONG\r\n",
        b"$4\r\na\r\nb\r\n",
    ];
    on_connection(|connection| exchange(connection, &requests.concat(), &replies.concat()));
}
