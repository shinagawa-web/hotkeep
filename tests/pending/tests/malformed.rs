use std::thread::{Builder, scope};
use support::{MISSING, OK, exchange, get, on_connection, set, until_closed};

const COUNT_ERROR: &[u8] = b"-ERR Protocol error: invalid multibulk length\r\n";
const LENGTH_ERROR: &[u8] = b"-ERR Protocol error: invalid bulk length\r\n";
const LINE_END_ERROR: &[u8] = b"-ERR Protocol error: invalid CRLF in request\r\n";
const NO_REPLY: &[u8] = b"";
const QUOTES_ERROR: &[u8] = b"-ERR Protocol error: unbalanced quotes in request\r\n";
const ZERO_BYTE_ERROR: &[u8] = b"-ERR Protocol error: embedded NUL byte in inline request\r\n";

fn check_refused(cases: &[(&[u8], &[u8])]) {
    scope(|scope| {
        for &(request, error) in cases {
            Builder::new()
                .name(request.escape_ascii().to_string())
                .spawn_scoped(scope, move || {
                    until_closed(|connection| exchange(connection, request, error));
                })
                .unwrap();
        }
    });
}

fn check_every_cut(request: &[u8], error: &[u8]) {
    scope(|scope| {
        for position in 1..request.len() {
            let (start, rest) = request.split_at(position);
            Builder::new()
                .name(format!("{} cut at {position}", request.escape_ascii()))
                .spawn_scoped(scope, move || {
                    until_closed(|connection| {
                        connection.send(start);
                        connection.expect_nothing_more();
                        exchange(connection, rest, error);
                    });
                })
                .unwrap();
        }
    });
}

fn check_line_without_end(waiting: &[u8], next: &[u8], error: &[u8]) {
    until_closed(|connection| {
        connection.send(waiting);
        connection.expect_nothing_more();
        exchange(connection, next, error);
    });
}

#[test]
fn count_too_large() {
    check_refused(&[
        (b"*2147483648\r\n", COUNT_ERROR),
        (b"*9223372036854775807\r\n", COUNT_ERROR),
        (b"*9223372036854775808\r\n", COUNT_ERROR),
        (b"*99999999999999999999\r\n", COUNT_ERROR),
        (b"*-9223372036854775809\r\n", COUNT_ERROR),
    ]);
}

#[test]
fn largest_count() {
    check_refused(&[(
        b"*2147483647\r\nX\r\n",
        b"-ERR Protocol error: expected '$', got 'X'\r\n",
    )]);
}

#[test]
fn zero_count_is_ignored() {
    on_connection(|connection| exchange(connection, b"*0\r\nPING\r\n", b"+PONG\r\n"));
}

#[test]
fn negative_count_is_ignored() {
    on_connection(|connection| {
        exchange(connection, b"*-1\r\nPING one\r\n", b"$3\r\none\r\n");
        exchange(connection, b"*-2\r\nPING two\r\n", b"$3\r\ntwo\r\n");
        exchange(
            connection,
            b"*-9223372036854775808\r\nPING smallest\r\n",
            b"$8\r\nsmallest\r\n",
        );
    });
}

#[test]
fn count_not_a_number() {
    check_refused(&[
        (b"*abc\r\n", COUNT_ERROR),
        (b"*\r\n", COUNT_ERROR),
        (b"*-\r\n", COUNT_ERROR),
        (b"*1abc\r\n", COUNT_ERROR),
        (b"*1 \r\n", COUNT_ERROR),
        (b"* 1\r\n", COUNT_ERROR),
        (b"*+1\r\n", COUNT_ERROR),
        (b"*01\r\n", COUNT_ERROR),
    ]);
}

#[test]
fn negative_length() {
    check_refused(&[
        (b"*1\r\n$-1\r\n", LENGTH_ERROR),
        (b"*1\r\n$-2\r\n", LENGTH_ERROR),
        (b"*1\r\n$-9223372036854775808\r\n", LENGTH_ERROR),
        (b"*1\r\n$-9223372036854775809\r\n", LENGTH_ERROR),
        (b"*2\r\n$3\r\nGET\r\n$-1\r\n", LENGTH_ERROR),
    ]);
}

#[test]
fn length_too_large() {
    check_refused(&[
        (b"*1\r\n$9223372036854775807\r\n", LENGTH_ERROR),
        (b"*1\r\n$9223372036854775808\r\n", LENGTH_ERROR),
        (b"*1\r\n$99999999999999999999\r\n", LENGTH_ERROR),
        (b"*2\r\n$3\r\nGET\r\n$9223372036854775807\r\n", LENGTH_ERROR),
    ]);
}

#[test]
fn length_not_a_number() {
    check_refused(&[
        (b"*1\r\n$abc\r\n", LENGTH_ERROR),
        (b"*1\r\n$\r\n", LENGTH_ERROR),
        (b"*1\r\n$-\r\n", LENGTH_ERROR),
        (b"*1\r\n$4abc\r\n", LENGTH_ERROR),
        (b"*1\r\n$4 \r\n", LENGTH_ERROR),
        (b"*1\r\n$ 4\r\n", LENGTH_ERROR),
        (b"*1\r\n$+4\r\n", LENGTH_ERROR),
        (b"*1\r\n$04\r\n", LENGTH_ERROR),
    ]);
}

#[test]
fn argument_without_dollar() {
    check_refused(&[
        (
            b"*1\r\nPING\r\n",
            b"-ERR Protocol error: expected '$', got 'P'\r\n",
        ),
        (
            b"*1\r\n:4\r\n",
            b"-ERR Protocol error: expected '$', got ':'\r\n",
        ),
        (
            b"*1\r\n*1\r\n",
            b"-ERR Protocol error: expected '$', got '*'\r\n",
        ),
        (
            b"*1\r\n\r\n",
            b"-ERR Protocol error: expected '$', got ' '\r\n",
        ),
        (
            b"*2\r\n$3\r\nGET\r\nkey\r\n",
            b"-ERR Protocol error: expected '$', got 'k'\r\n",
        ),
    ]);
}

#[test]
fn wrong_line_end() {
    check_refused(&[
        (b"*1\n$4\r\n", COUNT_ERROR),
        (b"*1\r\n$4\nPING\r\n", LENGTH_ERROR),
        (b"*1\rX", LINE_END_ERROR),
        (b"*1\r\n$4\rX", LINE_END_ERROR),
    ]);
}

#[test]
fn wrong_end_of_argument() {
    check_refused(&[
        (b"*1\r\n$4\r\nPINGXX", LINE_END_ERROR),
        (b"*1\r\n$4\r\nPING\n\r", LINE_END_ERROR),
        (b"*1\r\n$4\r\nPING\rX", LINE_END_ERROR),
        (b"*1\r\n$4\r\nPINGX\n", LINE_END_ERROR),
        (b"*1\r\n$3\r\nPING\r", LINE_END_ERROR),
    ]);
}

#[test]
fn inline_line_without_end() {
    check_line_without_end(
        &[b'a'; 65536],
        b"a",
        b"-ERR Protocol error: too big inline request\r\n",
    );
}

#[test]
fn count_line_without_end() {
    check_line_without_end(
        &[b"*".as_slice(), &[b'1'; 65535]].concat(),
        b"1",
        b"-ERR Protocol error: too big mbulk count string\r\n",
    );
}

#[test]
fn length_line_without_end() {
    check_line_without_end(
        &[b"*1\r\n$".as_slice(), &[b'1'; 65535]].concat(),
        b"1",
        b"-ERR Protocol error: too big bulk count string\r\n",
    );
}

#[test]
fn inline_empty_lines_are_ignored() {
    on_connection(|connection| {
        exchange(connection, b"\r\nPING\r\n", b"+PONG\r\n");
        exchange(connection, b"   \r\nPING\r\n", b"+PONG\r\n");
    });
}

#[test]
fn inline_spaces_around_words() {
    on_connection(|connection| {
        exchange(connection, b"  PING  \r\n", b"+PONG\r\n");
        exchange(connection, b"PING   a\r\n", b"$1\r\na\r\n");
    });
}

#[test]
fn inline_line_feed_only() {
    on_connection(|connection| {
        exchange(connection, b"PING\n", b"+PONG\r\n");
        exchange(connection, b"SET line-feed value\n", b"+OK\r\n");
        exchange(connection, b"GET line-feed\n", b"$5\r\nvalue\r\n");
    });
}

#[test]
fn inline_line_feeds_in_one_write() {
    on_connection(|connection| {
        exchange(
            connection,
            b"SET line-feeds one\nGET line-feeds\nPING\n",
            b"+OK\r\n$3\r\none\r\n+PONG\r\n",
        );
        exchange(
            connection,
            b"SET line-feeds two\r\nGET line-feeds\nPING a\r\nPING b\n",
            b"+OK\r\n$3\r\ntwo\r\n$1\r\na\r\n$1\r\nb\r\n",
        );
    });
}

#[test]
fn inline_quoted_value() {
    on_connection(|connection| {
        exchange(connection, b"SET single 'a b'\r\n", b"+OK\r\n");
        get(connection, b"single", b"$3\r\na b\r\n");
        exchange(connection, b"SET double \"c d\"\r\n", b"+OK\r\n");
        get(connection, b"double", b"$3\r\nc d\r\n");
    });
}

#[test]
fn inline_empty_quoted_value() {
    on_connection(|connection| {
        exchange(connection, b"SET empty-single ''\r\n", b"+OK\r\n");
        get(connection, b"empty-single", b"$0\r\n\r\n");
        exchange(connection, b"SET empty-double \"\"\r\n", b"+OK\r\n");
        get(connection, b"empty-double", b"$0\r\n\r\n");
    });
}

#[test]
fn inline_other_quote_inside_quotes() {
    on_connection(|connection| {
        exchange(connection, b"SET double-inside 'a\"b'\r\n", b"+OK\r\n");
        get(connection, b"double-inside", b"$3\r\na\"b\r\n");
        exchange(connection, b"SET single-inside \"a'b\"\r\n", b"+OK\r\n");
        get(connection, b"single-inside", b"$3\r\na'b\r\n");
    });
}

#[test]
fn inline_unbalanced_quotes() {
    check_refused(&[
        (b"PING 'a\r\n", QUOTES_ERROR),
        (b"PING \"a\r\n", QUOTES_ERROR),
        (b"PING a\"b\r\n", QUOTES_ERROR),
    ]);
}

#[test]
fn inline_zero_byte() {
    check_refused(&[
        (b"\0\r\n", ZERO_BYTE_ERROR),
        (b"PING a\0b\r\n", ZERO_BYTE_ERROR),
    ]);
}

#[test]
fn start_of_a_tls_handshake() {
    check_refused(&[(
        b"\x16\x03\x01\x02\x00\x01\x00\x01\xfc\x03\x03\x9b\x1f\xe2\x0a",
        ZERO_BYTE_ERROR,
    )]);
}

#[test]
fn post_closes_without_reply() {
    check_refused(&[
        (b"POST\r\n", NO_REPLY),
        (b"POST / HTTP/1.1\r\n", NO_REPLY),
        (b"post / HTTP/1.1\r\n", NO_REPLY),
        (b"PoSt / HTTP/1.1\r\n", NO_REPLY),
        (b"*1\r\n$4\r\nPOST\r\n", NO_REPLY),
        (b"*2\r\n$4\r\npost\r\n$1\r\n/\r\n", NO_REPLY),
    ]);
}

#[test]
fn host_closes_without_reply() {
    check_refused(&[
        (b"Host:\r\n", NO_REPLY),
        (b"Host: localhost\r\n", NO_REPLY),
        (b"host: localhost\r\n", NO_REPLY),
        (b"HOST: localhost\r\n", NO_REPLY),
        (b"*1\r\n$5\r\nHost:\r\n", NO_REPLY),
        (b"*2\r\n$5\r\nhOsT:\r\n$9\r\nlocalhost\r\n", NO_REPLY),
    ]);
}

#[test]
fn http_post_request_is_not_carried_out() {
    check_refused(&[(
        b"POST / HTTP/1.1\r\n\
          Host: localhost:6379\r\n\
          Content-Type: text/plain\r\n\
          Content-Length: 56\r\n\
          \r\n\
          *3\r\n$3\r\nSET\r\n$10\r\nhttp-array\r\n$1\r\n1\r\n\
          SET http-inline 1\r\n",
        NO_REPLY,
    )]);
    on_connection(|connection| {
        get(connection, b"http-array", MISSING);
        get(connection, b"http-inline", MISSING);
    });
}

#[test]
fn good_commands_before_the_broken_part() {
    check_refused(&[
        (
            b"*3\r\n$3\r\nSET\r\n$8\r\nbefore-1\r\n$3\r\none\r\n\
              PING\r\n\
              *1\r\n$x\r\n\
              *3\r\n$3\r\nSET\r\n$7\r\nafter-1\r\n$3\r\none\r\n",
            b"+OK\r\n+PONG\r\n-ERR Protocol error: invalid bulk length\r\n",
        ),
        (
            b"SET before-2 two\r\nPING\r\nPING 'a\r\nSET after-2 two\r\n",
            b"+OK\r\n+PONG\r\n-ERR Protocol error: unbalanced quotes in request\r\n",
        ),
        (
            b"SET before-3 three\r\nPING\r\n*x\r\nSET after-3 three\r\n",
            b"+OK\r\n+PONG\r\n-ERR Protocol error: invalid multibulk length\r\n",
        ),
    ]);
    on_connection(|connection| {
        get(connection, b"before-1", b"$3\r\none\r\n");
        get(connection, b"before-2", b"$3\r\ntwo\r\n");
        get(connection, b"before-3", b"$5\r\nthree\r\n");
        get(connection, b"after-1", MISSING);
        get(connection, b"after-2", MISSING);
        get(connection, b"after-3", MISSING);
    });
}

#[test]
fn broken_set_changes_nothing() {
    on_connection(|connection| set(connection, b"unchanged", b"old"));
    check_refused(&[
        (
            b"*3\r\n$3\r\nSET\r\n$9\r\nunchanged\r\n$-1\r\n",
            LENGTH_ERROR,
        ),
        (
            b"*3\r\n$3\r\nSET\r\n$9\r\nunchanged\r\n$3\r\nnewXX",
            LINE_END_ERROR,
        ),
        (b"SET unchanged 'new\r\n", QUOTES_ERROR),
    ]);
    on_connection(|connection| get(connection, b"unchanged", b"$3\r\nold\r\n"));
}

#[test]
fn other_connections_stay_open() {
    on_connection(|other| {
        exchange(other, b"SET other value\r\n", OK);
        other.send(b"*2\r\n$3\r\nGET\r\n$5\r\not");
        check_refused(&[
            (b"*1\r\n$-1\r\n", LENGTH_ERROR),
            (b"*x\r\n", COUNT_ERROR),
            (b"PING 'a\r\n", QUOTES_ERROR),
        ]);
        exchange(other, b"her\r\n", b"$5\r\nvalue\r\n");
    });
}

#[test]
fn broken_count_in_two_pieces() {
    check_every_cut(b"*1xy\r\n", COUNT_ERROR);
    check_every_cut(b"*9223372036854775808\r\n", COUNT_ERROR);
}

#[test]
fn broken_length_in_two_pieces() {
    check_every_cut(b"*1\r\n$-1\r\n", LENGTH_ERROR);
}

#[test]
fn broken_line_end_in_two_pieces() {
    check_every_cut(b"*1\rX", LINE_END_ERROR);
    check_every_cut(b"*1\r\n$4\r\nPINGXX", LINE_END_ERROR);
}

#[test]
fn broken_inline_in_two_pieces() {
    check_every_cut(b"PING 'ab\r\n", QUOTES_ERROR);
}
