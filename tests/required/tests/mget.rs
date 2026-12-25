use support::{Connection, MISSING, OK, bulk, exchange, get, on_connection, request, set};

const COUNT_ERROR: &[u8] = b"-ERR wrong number of arguments for 'mget' command\r\n";
const MB: usize = 1024 * 1024;

fn array(replies: &[&[u8]]) -> Vec<u8> {
    let count = format!("*{}\r\n", replies.len());
    [count.as_bytes(), &replies.concat()].concat()
}

fn mget(connection: &mut Connection, keys: &[&[u8]], replies: &[&[u8]]) {
    let arguments = [&[b"MGET".as_slice()], keys].concat();
    exchange(connection, &request(&arguments), &array(replies));
}

fn check_values(keys: &[&[u8]], values: &[&[u8]]) {
    let replies: Vec<_> = values.iter().map(|value| bulk(value)).collect();
    let replies: Vec<_> = replies.iter().map(Vec::as_slice).collect();
    on_connection(|connection| {
        for (key, value) in keys.iter().zip(values) {
            set(connection, key, value);
        }
        mget(connection, keys, &replies);
    });
}

fn hello_3(connection: &mut Connection) {
    let end = bulk(b"end of hello");
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"end of hello"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
    assert!(
        reply.starts_with(b"%"),
        "HELLO 3 was answered \"{}\"",
        reply.escape_ascii()
    );
}

#[test]
fn one_key() {
    on_connection(|connection| {
        set(connection, b"plain", b"value");
        exchange(
            connection,
            b"*2\r\n$4\r\nMGET\r\n$5\r\nplain\r\n",
            b"*1\r\n$5\r\nvalue\r\n",
        );
    });
}

#[test]
fn one_missing_key() {
    on_connection(|connection| {
        exchange(
            connection,
            b"*2\r\n$4\r\nMGET\r\n$9\r\nnever-set\r\n",
            b"*1\r\n$-1\r\n",
        );
        get(connection, b"never-set", MISSING);
    });
}

#[test]
fn several_keys_in_the_order_asked() {
    on_connection(|connection| {
        set(connection, b"order-1", b"one");
        set(connection, b"order-2", b"two");
        set(connection, b"order-3", b"three");
        mget(
            connection,
            &[b"order-3", b"order-1", b"order-2"],
            &[b"$5\r\nthree\r\n", b"$3\r\none\r\n", b"$3\r\ntwo\r\n"],
        );
    });
}

#[test]
fn missing_keys_among_present_ones() {
    on_connection(|connection| {
        set(connection, b"among-2", b"two");
        set(connection, b"among-4", b"four");
        mget(
            connection,
            &[b"among-1", b"among-2", b"among-3", b"among-4", b"among-5"],
            &[
                MISSING,
                b"$3\r\ntwo\r\n",
                MISSING,
                b"$4\r\nfour\r\n",
                MISSING,
            ],
        );
    });
}

#[test]
fn same_key_twice() {
    on_connection(|connection| {
        set(connection, b"twice", b"value");
        mget(
            connection,
            &[b"twice", b"twice-missing", b"twice", b"twice-missing"],
            &[b"$5\r\nvalue\r\n", MISSING, b"$5\r\nvalue\r\n", MISSING],
        );
    });
}

#[test]
fn overwritten_and_deleted_keys() {
    on_connection(|connection| {
        set(connection, b"overwritten", b"first");
        set(connection, b"overwritten", b"second value");
        set(connection, b"deleted", b"value");
        exchange(connection, &request(&[b"DEL", b"deleted"]), b":1\r\n");
        mget(
            connection,
            &[b"overwritten", b"deleted"],
            &[b"$12\r\nsecond value\r\n", MISSING],
        );
    });
}

#[test]
fn many_keys() {
    let keys: Vec<String> = (0..1000).map(|number| format!("many-{number}")).collect();
    let keys: Vec<&[u8]> = keys.iter().map(|key| key.as_bytes()).collect();
    let mut replies = vec![MISSING.to_vec(); keys.len()];
    on_connection(|connection| {
        for (key, reply) in keys.iter().zip(&mut replies).step_by(3) {
            set(connection, key, key);
            *reply = bulk(key);
        }
        let replies: Vec<_> = replies.iter().map(Vec::as_slice).collect();
        mget(connection, &keys, &replies);
    });
}

#[test]
fn large_values() {
    let first: Vec<u8> = (0..=250).cycle().take(3 * MB).collect();
    let second: Vec<u8> = (0..=240).rev().cycle().take(MB + 1).collect();
    on_connection(|connection| {
        set(connection, b"large-1", &first);
        set(connection, b"large-2", &second);
        set(connection, b"large-small", b"small");
        let (first, second) = (bulk(&first), bulk(&second));
        mget(
            connection,
            &[
                b"large-1",
                b"large-small",
                b"large-2",
                b"large-missing",
                b"large-1",
            ],
            &[&first, b"$5\r\nsmall\r\n", &second, MISSING, &first],
        );
    });
}

#[test]
fn empty_values() {
    on_connection(|connection| {
        set(connection, b"empty-value", b"");
        mget(
            connection,
            &[b"empty-value", b"empty-missing", b"empty-value"],
            &[b"$0\r\n\r\n", MISSING, b"$0\r\n\r\n"],
        );
    });
}

#[test]
fn empty_key() {
    on_connection(|connection| {
        mget(connection, &[b""], &[MISSING]);
        set(connection, b"", b"value");
        mget(
            connection,
            &[b"", b"empty-key-missing", b""],
            &[b"$5\r\nvalue\r\n", MISSING, b"$5\r\nvalue\r\n"],
        );
    });
}

#[test]
fn binary_keys() {
    check_values(
        &[
            b"binary",
            b"binary\0a",
            b"binary\0b",
            b"binary\r\na",
            b"binary\r\nb",
            b"binary\xfe",
            b"binary\xff",
        ],
        &[b"1", b"2", b"3", b"4", b"5", b"6", b"7"],
    );
}

#[test]
fn binary_values() {
    let every_byte: Vec<u8> = (0..=255).collect();
    check_values(
        &[b"bytes-1", b"bytes-2", b"bytes-3", b"bytes-4"],
        &[b"$-1\r\n", &every_byte, b"*1\r\n$4\r\nPING\r\n", b"\r\n"],
    );
}

#[test]
fn set_on_another_connection() {
    on_connection(|second| {
        on_connection(|first| {
            mget(second, &[b"shared"], &[MISSING]);
            set(first, b"shared", b"value");
            mget(second, &[b"shared"], &[b"$5\r\nvalue\r\n"]);
        });
    });
}

#[test]
fn no_key() {
    on_connection(|connection| {
        exchange(connection, b"*1\r\n$4\r\nMGET\r\n", COUNT_ERROR);
        exchange(connection, &request(&[b"mGeT"]), COUNT_ERROR);
        exchange(connection, b"MGET\r\n", COUNT_ERROR);
        exchange(connection, b"PING\r\n", b"+PONG\r\n");
    });
}

#[test]
fn lower_and_mixed_case() {
    on_connection(|connection| {
        set(connection, b"letters", b"value");
        for name in [b"mget", b"mGeT"] {
            exchange(
                connection,
                &request(&[name, b"letters", b"LETTERS"]),
                b"*2\r\n$5\r\nvalue\r\n$-1\r\n",
            );
        }
    });
}

#[test]
fn inline() {
    on_connection(|connection| {
        set(connection, b"inline-1", b"one");
        set(connection, b"inline 2", b"two");
        exchange(
            connection,
            b"MGET inline-1\r\n",
            &array(&[b"$3\r\none\r\n"]),
        );
        exchange(
            connection,
            b"mget \"inline 2\" inline-3 inline-1\r\n",
            &array(&[b"$3\r\ntwo\r\n", MISSING, b"$3\r\none\r\n"]),
        );
    });
}

#[test]
fn pipeline() {
    let requests = [
        request(&[b"MGET", b"pipeline-1", b"pipeline-2"]),
        request(&[b"SET", b"pipeline-1", b"one"]),
        request(&[b"MGET", b"pipeline-1", b"pipeline-2"]),
        request(&[b"MGET"]),
        request(&[b"SET", b"pipeline-2", b"two"]),
        b"MGET pipeline-1 pipeline-2\r\n".to_vec(),
        request(&[b"PING"]),
    ];
    let replies = [
        array(&[MISSING, MISSING]),
        OK.to_vec(),
        array(&[b"$3\r\none\r\n", MISSING]),
        COUNT_ERROR.to_vec(),
        OK.to_vec(),
        array(&[b"$3\r\none\r\n", b"$3\r\ntwo\r\n"]),
        b"+PONG\r\n".to_vec(),
    ];
    on_connection(|connection| exchange(connection, &requests.concat(), &replies.concat()));
}

#[test]
fn missing_keys_after_hello_3() {
    on_connection(|connection| {
        set(connection, b"hello-1", b"one");
        set(connection, b"hello-empty", b"");
        hello_3(connection);
        mget(
            connection,
            &[b"hello-2", b"hello-1", b"hello-empty", b"hello-2"],
            &[b"_\r\n", b"$3\r\none\r\n", b"$0\r\n\r\n", b"_\r\n"],
        );
        mget(connection, &[b"hello-2"], &[b"_\r\n"]);
    });
}
