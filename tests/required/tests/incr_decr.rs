use std::thread::scope;
use support::{
    Connection, MISSING, OK, bulk, exchange, get, on_connection, on_connections, request, set,
};

const INCR_COUNT: &[u8] = b"-ERR wrong number of arguments for 'incr' command\r\n";
const DECR_COUNT: &[u8] = b"-ERR wrong number of arguments for 'decr' command\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const OVERFLOW: &[u8] = b"-ERR increment or decrement would overflow\r\n";
const CLIENTS: usize = 16;

fn incr(connection: &mut Connection, key: &[u8], reply: &[u8]) {
    exchange(connection, &request(&[b"INCR", key]), reply);
}

fn decr(connection: &mut Connection, key: &[u8], reply: &[u8]) {
    exchange(connection, &request(&[b"DECR", key]), reply);
}

fn integer(number: i64) -> Vec<u8> {
    format!(":{number}\r\n").into_bytes()
}

fn check_steps(key: &[u8], numbers: &[i64]) {
    on_connection(|connection| {
        for number in numbers {
            let (below, above) = (number - 1, number + 1);
            set(connection, key, number.to_string().as_bytes());
            incr(connection, key, &integer(above));
            get(connection, key, &bulk(above.to_string().as_bytes()));
            decr(connection, key, &integer(*number));
            get(connection, key, &bulk(number.to_string().as_bytes()));
            decr(connection, key, &integer(below));
            get(connection, key, &bulk(below.to_string().as_bytes()));
        }
    });
}

fn check_refused(key: &[u8], values: &[&[u8]]) {
    on_connection(|connection| {
        for value in values {
            set(connection, key, value);
            incr(connection, key, NOT_A_NUMBER);
            get(connection, key, &bulk(value));
            decr(connection, key, NOT_A_NUMBER);
            get(connection, key, &bulk(value));
        }
    });
}

fn check_many_clients(key: &[u8], rounds: usize, together: usize) {
    let start = 1_000_000;
    let requests = request(&[b"INCR", key]).repeat(together);
    let length = integer(start).len();
    on_connection(|connection| set(connection, key, start.to_string().as_bytes()));
    let mut replies = Vec::new();
    on_connections(CLIENTS, |connections| {
        scope(|scope| {
            let clients: Vec<_> = connections
                .iter_mut()
                .map(|connection| {
                    scope.spawn(|| {
                        let mut received = Vec::new();
                        for _ in 0..rounds {
                            connection.send(&requests);
                            received.extend(connection.receive_exactly(length * together));
                        }
                        received
                    })
                })
                .collect();
            for client in clients {
                let received = client.join().unwrap();
                assert!(received.chunks(length).is_sorted());
                replies.extend(received.chunks(length).map(<[u8]>::to_vec));
            }
        });
    });
    replies.sort();
    let total = start + (CLIENTS * rounds * together) as i64;
    let expected: Vec<_> = (start + 1..=total).map(integer).collect();
    assert!(replies == expected, "a number is missing or came twice");
    on_connection(|connection| get(connection, key, &bulk(total.to_string().as_bytes())));
}

#[test]
fn incr_missing_key() {
    on_connection(|connection| {
        get(connection, b"incr-missing", MISSING);
        exchange(
            connection,
            b"*2\r\n$4\r\nINCR\r\n$12\r\nincr-missing\r\n",
            b":1\r\n",
        );
        get(connection, b"incr-missing", b"$1\r\n1\r\n");
        incr(connection, b"incr-missing", b":2\r\n");
        get(connection, b"incr-missing", b"$1\r\n2\r\n");
    });
}

#[test]
fn decr_missing_key() {
    on_connection(|connection| {
        get(connection, b"decr-missing", MISSING);
        exchange(
            connection,
            b"*2\r\n$4\r\nDECR\r\n$12\r\ndecr-missing\r\n",
            b":-1\r\n",
        );
        get(connection, b"decr-missing", b"$2\r\n-1\r\n");
        decr(connection, b"decr-missing", b":-2\r\n");
        get(connection, b"decr-missing", b"$2\r\n-2\r\n");
    });
}

#[test]
fn deleted_key_starts_again() {
    on_connection(|connection| {
        set(connection, b"deleted", b"41");
        incr(connection, b"deleted", b":42\r\n");
        exchange(connection, &request(&[b"DEL", b"deleted"]), b":1\r\n");
        incr(connection, b"deleted", b":1\r\n");
    });
}

#[test]
fn numbers_around_zero() {
    check_steps(b"around-zero", &[0, 1, -1]);
}

#[test]
fn numbers_that_change_length() {
    check_steps(
        b"change-length",
        &[9, 10, 99, 100, 999_999, -9, -10, -99, -100],
    );
}

#[test]
fn negative_numbers() {
    check_steps(b"negative", &[-5, -41, -1_234_567_890_123]);
}

#[test]
fn numbers_beyond_32_bits() {
    check_steps(
        b"beyond-32-bits",
        &[
            i32::MAX.into(),
            i32::MIN.into(),
            u32::MAX.into(),
            1 << 53,
            -(1 << 53),
        ],
    );
}

#[test]
fn largest_number() {
    on_connection(|connection| {
        set(connection, b"largest", b"9223372036854775806");
        incr(connection, b"largest", b":9223372036854775807\r\n");
        for _ in 0..2 {
            incr(connection, b"largest", OVERFLOW);
            get(connection, b"largest", b"$19\r\n9223372036854775807\r\n");
        }
        decr(connection, b"largest", b":9223372036854775806\r\n");
        get(connection, b"largest", b"$19\r\n9223372036854775806\r\n");
    });
}

#[test]
fn smallest_number() {
    on_connection(|connection| {
        set(connection, b"smallest", b"-9223372036854775807");
        decr(connection, b"smallest", b":-9223372036854775808\r\n");
        for _ in 0..2 {
            decr(connection, b"smallest", OVERFLOW);
            get(connection, b"smallest", b"$20\r\n-9223372036854775808\r\n");
        }
        incr(connection, b"smallest", b":-9223372036854775807\r\n");
        get(connection, b"smallest", b"$20\r\n-9223372036854775807\r\n");
    });
}

#[test]
fn largest_and_smallest_number_from_set() {
    on_connection(|connection| {
        set(connection, b"limits", b"9223372036854775807");
        incr(connection, b"limits", OVERFLOW);
        decr(connection, b"limits", b":9223372036854775806\r\n");
        set(connection, b"limits", b"-9223372036854775808");
        decr(connection, b"limits", OVERFLOW);
        incr(connection, b"limits", b":-9223372036854775807\r\n");
    });
}

#[test]
fn numbers_out_of_range() {
    check_refused(
        b"out-of-range",
        &[
            b"9223372036854775808",
            b"-9223372036854775809",
            b"18446744073709551615",
            b"18446744073709551616",
            b"99999999999999999999999",
            &[b'1'; 200],
        ],
    );
}

#[test]
fn values_not_numbers() {
    check_refused(
        b"not-numbers",
        &[
            b"value", b"12a", b"a12", b"1.0", b"1e3", b"0x10", b"1_000", b"1,000", b"inf", b"nan",
        ],
    );
}

#[test]
fn empty_value() {
    check_refused(b"empty-value", &[b""]);
}

#[test]
fn leading_zeros() {
    check_refused(
        b"leading-zeros",
        &[b"00", b"01", b"007", b"-01", b"0000000000000000000000001"],
    );
}

#[test]
fn signs() {
    check_refused(
        b"signs",
        &[b"+1", b"+0", b"-0", b"-", b"+", b"--1", b"+-1", b"1-"],
    );
}

#[test]
fn spaces() {
    check_refused(
        b"spaces",
        &[
            b" ", b" 1", b"1 ", b"- 1", b"1 000", b"\t1", b"1\n", b"1\r\n",
        ],
    );
}

#[test]
fn binary_values() {
    check_refused(
        b"binary-values",
        &[b"\0", b"1\0", b"\x001", b"\x01", b"\xff", b"\xef\xbc\x91"],
    );
}

#[test]
fn number_after_refused_value() {
    on_connection(|connection| {
        set(connection, b"after-refused", b"value");
        incr(connection, b"after-refused", NOT_A_NUMBER);
        set(connection, b"after-refused", b"7");
        incr(connection, b"after-refused", b":8\r\n");
    });
}

#[test]
fn empty_key() {
    on_connection(|connection| {
        incr(connection, b"", b":1\r\n");
        get(connection, b"", b"$1\r\n1\r\n");
        decr(connection, b"", b":0\r\n");
        get(connection, b"", b"$1\r\n0\r\n");
    });
}

#[test]
fn binary_keys() {
    let keys: [&[u8]; 6] = [
        b"binary",
        b"binary\0a",
        b"binary\0b",
        b"binary\r\na",
        b"binary\xfe",
        b"binary\xff",
    ];
    on_connection(|connection| {
        for (key, value) in keys.iter().zip(1..) {
            set(connection, key, (value * 10).to_string().as_bytes());
        }
        for (key, value) in keys.iter().zip(1..) {
            incr(connection, key, &integer(value * 10 + 1));
            decr(connection, key, &integer(value * 10));
            decr(connection, key, &integer(value * 10 - 1));
        }
    });
}

#[test]
fn wrong_number_of_arguments() {
    on_connection(|connection| {
        set(connection, b"count", b"5");
        exchange(connection, b"*1\r\n$4\r\nINCR\r\n", INCR_COUNT);
        exchange(connection, b"*1\r\n$4\r\nDECR\r\n", DECR_COUNT);
        exchange(connection, &request(&[b"INCR", b"count", b"2"]), INCR_COUNT);
        exchange(connection, &request(&[b"dEcR", b"count", b"2"]), DECR_COUNT);
        exchange(connection, b"INCR\r\n", INCR_COUNT);
        exchange(connection, b"DECR count 2\r\n", DECR_COUNT);
        get(connection, b"count", b"$1\r\n5\r\n");
    });
}

#[test]
fn lower_and_mixed_case() {
    on_connection(|connection| {
        exchange(connection, &request(&[b"incr", b"letters"]), b":1\r\n");
        exchange(connection, &request(&[b"iNcR", b"letters"]), b":2\r\n");
        exchange(connection, &request(&[b"decr", b"letters"]), b":1\r\n");
        exchange(connection, &request(&[b"DeCr", b"letters"]), b":0\r\n");
    });
}

#[test]
fn inline() {
    on_connection(|connection| {
        exchange(connection, b"INCR inline\r\n", b":1\r\n");
        exchange(connection, b"incr inline\r\n", b":2\r\n");
        exchange(connection, b"DECR inline\r\n", b":1\r\n");
        exchange(connection, b"dEcR inline\n", b":0\r\n");
        exchange(connection, b"GET inline\r\n", b"$1\r\n0\r\n");
    });
}

#[test]
fn pipeline() {
    let requests = [
        request(&[b"INCR", b"pipeline"]),
        request(&[b"INCR", b"pipeline"]),
        request(&[b"GET", b"pipeline"]),
        request(&[b"INCR"]),
        b"DECR pipeline\r\n".to_vec(),
        request(&[b"SET", b"pipeline", b"value"]),
        request(&[b"INCR", b"pipeline"]),
        request(&[b"SET", b"pipeline", b"-1"]),
        request(&[b"DECR", b"pipeline"]),
        request(&[b"GET", b"pipeline"]),
    ];
    let replies = [
        b":1\r\n".as_slice(),
        b":2\r\n",
        b"$1\r\n2\r\n",
        INCR_COUNT,
        b":1\r\n",
        OK,
        NOT_A_NUMBER,
        OK,
        b":-2\r\n",
        b"$2\r\n-2\r\n",
    ];
    on_connection(|connection| exchange(connection, &requests.concat(), &replies.concat()));
}

#[test]
fn two_connections_in_turn() {
    on_connection(|second| {
        on_connection(|first| {
            incr(first, b"in-turn", b":1\r\n");
            incr(second, b"in-turn", b":2\r\n");
            decr(first, b"in-turn", b":1\r\n");
            get(second, b"in-turn", b"$1\r\n1\r\n");
        });
    });
}

#[test]
fn many_clients_one_by_one() {
    check_many_clients(b"one-by-one", 100, 1);
}

#[test]
fn many_clients_in_pipelines() {
    check_many_clients(b"in-pipelines", 10, 100);
}

#[test]
fn many_clients_up_and_down() {
    let requests = [
        request(&[b"INCR", b"up-and-down"]),
        request(&[b"DECR", b"up-and-down"]),
    ];
    let start = 5_000_000;
    let length = integer(start).len();
    on_connection(|connection| {
        set(connection, b"up-and-down", start.to_string().as_bytes());
    });
    on_connections(CLIENTS, |connections| {
        scope(|scope| {
            for (number, connection) in connections.iter_mut().enumerate() {
                let request = &requests[usize::from(number % 4 == 0)];
                scope.spawn(move || {
                    for _ in 0..100 {
                        connection.send(request);
                        connection.receive_exactly(length);
                    }
                });
            }
        });
    });
    on_connection(|connection| get(connection, b"up-and-down", b"$7\r\n5000800\r\n"));
}
