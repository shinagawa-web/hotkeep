use std::thread::{Builder, scope, sleep};
use std::time::Duration;
use support::{Connection, OK, bulk, exchange, get, on_connection, request, set};

const PAUSE: Duration = Duration::from_millis(10);

fn send_in_pieces<'a>(connection: &mut Connection, pieces: impl IntoIterator<Item = &'a [u8]>) {
    for piece in pieces {
        connection.send(piece);
        sleep(PAUSE);
    }
}

fn check_byte_by_byte(connection: &mut Connection, request: &[u8], reply: &[u8]) {
    send_in_pieces(connection, request.chunks(1));
    connection.expect_reply(reply);
}

fn check_every_cut(prefix: &str, value: &[u8], request: impl Fn(&[u8]) -> Vec<u8> + Sync) {
    let check = |position: usize| {
        let key = format!("{prefix}-{position:02}");
        let request = request(key.as_bytes());
        let (start, rest) = request.split_at(position);
        on_connection(|connection| {
            connection.send(start);
            connection.expect_nothing_more();
            connection.send(rest);
            connection.expect_reply(OK);
            get(connection, key.as_bytes(), &bulk(value));
        });
    };
    let length = request(format!("{prefix}-00").as_bytes()).len();
    scope(|scope| {
        for position in 1..length {
            Builder::new()
                .name(format!("cut at {position}"))
                .spawn_scoped(scope, move || check(position))
                .unwrap();
        }
    });
}

fn check_no_reply_before_the_end(request: &[u8], reply: &[u8]) {
    let (start, last) = request.split_at(request.len() - 1);
    on_connection(|connection| {
        connection.send(start);
        connection.expect_nothing_more();
        exchange(connection, last, reply);
    });
}

fn check_shared_piece(pieces: [&[u8]; 3], first_reply: &[u8], second_reply: &[u8]) {
    on_connection(|connection| {
        send_in_pieces(connection, [pieces[0]]);
        exchange(connection, pieces[1], first_reply);
        connection.expect_nothing_more();
        exchange(connection, pieces[2], second_reply);
    });
}

#[test]
fn ping_byte_by_byte() {
    on_connection(|connection| {
        check_byte_by_byte(connection, b"*1\r\n$4\r\nPING\r\n", b"+PONG\r\n");
    });
}

#[test]
fn set_and_get_byte_by_byte() {
    on_connection(|connection| {
        check_byte_by_byte(connection, &request(&[b"SET", b"bytes", b"a\r\nb"]), OK);
        check_byte_by_byte(
            connection,
            &request(&[b"GET", b"bytes"]),
            b"$4\r\na\r\nb\r\n",
        );
    });
}

#[test]
fn inline_byte_by_byte() {
    on_connection(|connection| {
        check_byte_by_byte(connection, b"PING\r\n", b"+PONG\r\n");
        check_byte_by_byte(connection, b"SET inline-bytes value\r\n", OK);
        check_byte_by_byte(connection, b"GET inline-bytes\r\n", b"$5\r\nvalue\r\n");
    });
}

#[test]
fn set_cut_at_every_position() {
    let value = b"a\r\n*2\r\n$3\r\nGET\r\n$1\r\nb\r\n+OK\r\n";
    check_every_cut("array-cut", value, |key| request(&[b"SET", key, value]));
}

#[test]
fn inline_set_cut_at_every_position() {
    check_every_cut("inline-cut", b"value", |key| {
        [b"SET ", key, b" value\r\n"].concat()
    });
}

#[test]
fn set_in_many_pieces() {
    on_connection(|connection| {
        let pieces: [&[u8]; 8] = [
            b"*",
            b"3\r",
            b"\n$3\r\nS",
            b"ET\r\n$1",
            b"1\r\nmany",
            b"-pieces\r\n$1",
            b"0\r\n12\r",
            b"\n\r\n$1\r\n\r",
        ];
        send_in_pieces(connection, pieces);
        exchange(connection, b"\n", OK);
        get(connection, b"many-pieces", b"$10\r\n12\r\n\r\n$1\r\n\r\n");
    });
}

#[test]
fn large_value_in_pieces() {
    let value: String = (0..8000).map(|number| format!("{number:05}")).collect();
    on_connection(|connection| {
        let request = request(&[b"SET", b"large", value.as_bytes()]);
        send_in_pieces(connection, request.chunks(2999));
        connection.expect_reply(OK);
        get(connection, b"large", &bulk(value.as_bytes()));
    });
}

#[test]
fn end_and_start_in_the_same_piece() {
    check_shared_piece(
        [
            b"*3\r\n$3\r\nSET\r\n$6\r\nshared\r\n$5\r\nva",
            b"lue\r\n*2\r\n$3\r\nGET\r\n$6\r\nsha",
            b"red\r\n",
        ],
        b"+OK\r\n",
        b"$5\r\nvalue\r\n",
    );
}

#[test]
fn inline_end_and_start_in_the_same_piece() {
    check_shared_piece(
        [
            b"SET inline-shared va",
            b"lue\r\nGET inline-sha",
            b"red\r\n",
        ],
        b"+OK\r\n",
        b"$5\r\nvalue\r\n",
    );
}

#[test]
fn no_reply_before_the_end() {
    check_no_reply_before_the_end(b"*1\r\n$4\r\nPING\r\n", b"+PONG\r\n");
    check_no_reply_before_the_end(b"*2\r\n$3\r\nGET\r\n$9\r\nnever-set\r\n", b"$-1\r\n");
}

#[test]
fn no_reply_before_the_end_inline() {
    check_no_reply_before_the_end(b"PING\r\n", b"+PONG\r\n");
    check_no_reply_before_the_end(b"GET never-set\r\n", b"$-1\r\n");
}

#[test]
fn waiting_request_does_not_block_others() {
    on_connection(|waiting| {
        waiting.send(b"*2\r\n$3\r\nGET\r\n$7\r\nwai");
        waiting.expect_nothing_more();
        on_connection(|other| {
            set(other, b"waiting", b"value");
            get(other, b"waiting", b"$5\r\nvalue\r\n");
        });
        exchange(waiting, b"ting\r\n", b"$5\r\nvalue\r\n");
    });
}
