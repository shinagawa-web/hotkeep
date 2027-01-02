use std::thread::{Builder, scope, sleep};
use std::time::Duration;
use support::{
    MISSING, OK, bulk, exchange, get, on_connection, request, set, then_disconnect, until_closed,
};

const MB: usize = 1024 * 1024;
const PIECE: usize = 64 * 1024;
const PAUSE: Duration = Duration::from_millis(1);
const LENGTH_ERROR: &[u8] = b"-ERR Protocol error: invalid bulk length\r\n";

// Each part of 1 KB starts with a number of its own, so a part that is lost, doubled
// or in another place is found.
fn content(seed: u64, length: usize) -> Vec<u8> {
    let mut content: Vec<u8> = (0..=255).chain(*b"\r\n").collect();
    let mut state = seed;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state.to_le_bytes()
    };
    let same: Vec<u8> = (0..127).flat_map(|_| next()).collect();
    while content.len() < length {
        content.extend_from_slice(&next());
        content.extend_from_slice(&same);
    }
    content.truncate(length);
    content
}

fn check_set_and_get(key: &[u8], value: &[u8]) {
    on_connection(|connection| {
        set(connection, key, value);
        get(connection, key, &bulk(value));
    });
}

#[test]
fn one_megabyte_written_out() {
    let value = content(1, 1048576);
    on_connection(|connection| {
        let start = b"*3\r\n$3\r\nSET\r\n$11\r\nwritten-out\r\n$1048576\r\n";
        let request = [start, value.as_slice(), b"\r\n"].concat();
        exchange(connection, &request, b"+OK\r\n");
        let reply = [b"$1048576\r\n", value.as_slice(), b"\r\n"].concat();
        exchange(
            connection,
            b"*2\r\n$3\r\nGET\r\n$11\r\nwritten-out\r\n",
            &reply,
        );
    });
}

#[test]
fn five_megabytes() {
    check_set_and_get(b"five", &content(2, 5 * MB + 1));
}

#[test]
fn sixteen_megabytes() {
    check_set_and_get(b"sixteen", &content(3, 16 * MB));
}

#[test]
fn large_and_small_values_replace_each_other() {
    let first = content(4, 5 * MB);
    let second = content(5, 3 * MB);
    on_connection(|connection| {
        for value in [&first, b"small".as_slice(), &second] {
            set(connection, b"replaced", value);
            get(connection, b"replaced", &bulk(value));
        }
    });
}

#[test]
fn deleted_large_value() {
    let first = content(6, 5 * MB);
    let second = content(7, 3 * MB);
    on_connection(|connection| {
        set(connection, b"deleted", &first);
        exchange(connection, &request(&[b"DEL", b"deleted"]), b":1\r\n");
        get(connection, b"deleted", MISSING);
        set(connection, b"deleted", &second);
        get(connection, b"deleted", &bulk(&second));
    });
}

#[test]
fn ping_with_a_large_argument() {
    let argument = content(8, 5 * MB);
    on_connection(|connection| {
        exchange(
            connection,
            &request(&[b"PING", &argument]),
            &bulk(&argument),
        );
    });
}

#[test]
fn large_keys_that_differ_in_the_last_byte() {
    let start = content(9, 500_000);
    let first = [&start, b"1".as_slice()].concat();
    let second = [&start, b"2".as_slice()].concat();
    on_connection(|connection| {
        set(connection, &first, b"one");
        get(connection, &second, MISSING);
        set(connection, &second, b"two");
        get(connection, &first, b"$3\r\none\r\n");
        get(connection, &second, b"$3\r\ntwo\r\n");
        exchange(connection, &request(&[b"DEL", &first]), b":1\r\n");
        get(connection, &first, MISSING);
        get(connection, &second, b"$3\r\ntwo\r\n");
    });
}

#[test]
fn length_over_the_limit() {
    until_closed(|connection| {
        exchange(
            connection,
            b"*3\r\n$3\r\nSET\r\n$10\r\nover-limit\r\n$536870913\r\n",
            LENGTH_ERROR,
        );
    });
    until_closed(|connection| {
        exchange(
            connection,
            b"*2\r\n$3\r\nGET\r\n$536870913\r\n",
            LENGTH_ERROR,
        );
    });
    on_connection(|connection| get(connection, b"over-limit", MISSING));
}

#[test]
fn length_at_the_limit() {
    then_disconnect(|connection| {
        connection.send(b"*3\r\n$3\r\nSET\r\n$8\r\nat-limit\r\n$536870912\r\n");
        connection.expect_nothing_more();
    });
    then_disconnect(|connection| {
        connection.send(b"*2\r\n$3\r\nGET\r\n$536870912\r\n");
        connection.expect_nothing_more();
    });
    on_connection(|connection| {
        get(connection, b"at-limit", MISSING);
        set(connection, b"at-limit", b"value");
        get(connection, b"at-limit", b"$5\r\nvalue\r\n");
    });
}

#[test]
fn several_announced_lengths_at_the_limit() {
    let header = b"*3\r\n$3\r\nSET\r\n$9\r\nannounced\r\n$536870912\r\n";
    then_disconnect(|first| {
        then_disconnect(|second| {
            then_disconnect(|third| {
                then_disconnect(|fourth| {
                    for waiting in [first, second, third, fourth] {
                        waiting.send(header);
                        waiting.expect_nothing_more();
                    }
                    on_connection(|other| {
                        set(other, b"announced", b"value");
                        get(other, b"announced", b"$5\r\nvalue\r\n");
                    });
                });
            });
        });
    });
}

#[test]
fn slow_reader_does_not_block_others() {
    let value = content(10, 16 * MB);
    on_connection(|slow| {
        set(slow, b"read-slowly", &value);
        on_connection(|other| {
            slow.send(&request(&[b"GET", b"read-slowly"]));
            for (number, piece) in bulk(&value).chunks(PIECE).enumerate() {
                let number = number.to_string();
                set(other, b"while-reading", number.as_bytes());
                get(other, b"while-reading", &bulk(number.as_bytes()));
                slow.expect_reply(piece);
                sleep(PAUSE);
            }
        });
    });
}

#[test]
fn slow_writer_does_not_block_others() {
    let value = content(11, 5 * MB);
    on_connection(|slow| {
        on_connection(|other| {
            let request = request(&[b"SET", b"sent-slowly", &value]);
            for (number, piece) in request.chunks(PIECE).enumerate() {
                slow.send(piece);
                let number = number.to_string();
                set(other, b"while-sending", number.as_bytes());
                get(other, b"while-sending", &bulk(number.as_bytes()));
                sleep(PAUSE);
            }
        });
        slow.expect_reply(OK);
        get(slow, b"sent-slowly", &bulk(&value));
    });
}

#[test]
fn several_connections_at_the_same_time() {
    scope(|scope| {
        for number in 0..4 {
            Builder::new()
                .name(format!("connection {number}"))
                .spawn_scoped(scope, move || {
                    let key = format!("same-time-{number}");
                    on_connection(|connection| {
                        for round in 0..3 {
                            let value = content(100 + number * 10 + round, 4 * MB);
                            set(connection, key.as_bytes(), &value);
                            get(connection, key.as_bytes(), &bulk(&value));
                        }
                    });
                })
                .unwrap();
        }
    });
}

#[test]
fn several_large_replies_to_one_write() {
    let first = content(12, 5 * MB);
    let second = content(13, 5 * MB + 1);
    let get_first = request(&[b"GET", b"several-first"]);
    let get_second = request(&[b"GET", b"several-second"]);
    on_connection(|connection| {
        set(connection, b"several-first", &first);
        set(connection, b"several-second", &second);
        let ping = b"*1\r\n$4\r\nPING\r\n".as_slice();
        connection.send(&[&get_first, &get_second, ping, &get_first, &get_second].concat());
        connection.expect_reply(&bulk(&first));
        connection.expect_reply(&bulk(&second));
        connection.expect_reply(b"+PONG\r\n");
        connection.expect_reply(&bulk(&first));
        connection.expect_reply(&bulk(&second));
    });
}
