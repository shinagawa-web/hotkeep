use support::{Connection, OK, exchange, get, on_connection, request, set};

const COUNT_ERROR: &[u8] = b"-ERR wrong number of arguments for 'exists' command\r\n";

fn exists(connection: &mut Connection, keys: &[&[u8]], reply: &[u8]) {
    let arguments = [&[b"EXISTS".as_slice()], keys].concat();
    exchange(connection, &request(&arguments), reply);
}

fn check_others_are_missing(key: &[u8], others: &[&[u8]]) {
    on_connection(|connection| {
        set(connection, key, b"value");
        exists(connection, &[key], b":1\r\n");
        for other in others {
            exists(connection, &[other], b":0\r\n");
        }
    });
}

#[test]
fn existing_key() {
    on_connection(|connection| {
        set(connection, b"plain", b"value");
        exchange(
            connection,
            b"*2\r\n$6\r\nEXISTS\r\n$5\r\nplain\r\n",
            b":1\r\n",
        );
        get(connection, b"plain", b"$5\r\nvalue\r\n");
    });
}

#[test]
fn missing_key() {
    on_connection(|connection| {
        exists(connection, &[b"never-set"], b":0\r\n");
        exists(connection, &[b"never-set"], b":0\r\n");
    });
}

#[test]
fn deleted_key() {
    on_connection(|connection| {
        set(connection, b"deleted", b"value");
        exists(connection, &[b"deleted"], b":1\r\n");
        exchange(connection, &request(&[b"DEL", b"deleted"]), b":1\r\n");
        exists(connection, &[b"deleted"], b":0\r\n");
        set(connection, b"deleted", b"again");
        exists(connection, &[b"deleted"], b":1\r\n");
    });
}

#[test]
fn several_keys() {
    on_connection(|connection| {
        set(connection, b"several-1", b"one");
        set(connection, b"several-2", b"two");
        set(connection, b"several-3", b"three");
        exists(
            connection,
            &[b"several-1", b"several-2", b"several-3"],
            b":3\r\n",
        );
    });
}

#[test]
fn existing_and_missing_keys() {
    on_connection(|connection| {
        set(connection, b"mixed-2", b"two");
        set(connection, b"mixed-4", b"four");
        exists(
            connection,
            &[b"mixed-1", b"mixed-2", b"mixed-3", b"mixed-4", b"mixed-5"],
            b":2\r\n",
        );
    });
}

#[test]
fn same_key_twice() {
    on_connection(|connection| {
        set(connection, b"twice", b"value");
        exists(connection, &[b"twice", b"twice"], b":2\r\n");
        exists(
            connection,
            &[b"twice", b"twice-missing", b"twice"],
            b":2\r\n",
        );
        exists(connection, &[b"twice-missing", b"twice-missing"], b":0\r\n");
    });
}

#[test]
fn many_keys() {
    let keys: Vec<String> = (0..1000).map(|number| format!("many-{number}")).collect();
    let keys: Vec<&[u8]> = keys.iter().map(|key| key.as_bytes()).collect();
    on_connection(|connection| {
        for key in keys.iter().step_by(4) {
            set(connection, key, b"value");
        }
        exists(connection, &keys, b":250\r\n");
    });
}

#[test]
fn empty_value() {
    on_connection(|connection| {
        set(connection, b"empty-value", b"");
        exists(connection, &[b"empty-value"], b":1\r\n");
    });
}

#[test]
fn empty_key() {
    on_connection(|connection| {
        exists(connection, &[b""], b":0\r\n");
        set(connection, b"", b"value");
        exists(connection, &[b""], b":1\r\n");
        exists(connection, &[b"", b""], b":2\r\n");
    });
}

#[test]
fn keys_that_differ_in_case() {
    check_others_are_missing(b"Case", &[b"case", b"CASE"]);
}

#[test]
fn keys_that_differ_after_line_break() {
    check_others_are_missing(b"line\r\na", &[b"line", b"line\r\n", b"line\r\nb"]);
}

#[test]
fn keys_that_differ_after_zero_byte() {
    check_others_are_missing(b"zero\0a", &[b"zero", b"zero\0", b"zero\0b"]);
}

#[test]
fn keys_that_differ_in_bytes_not_utf8() {
    check_others_are_missing(b"utf8\xff", &[b"utf8\xfe", b"utf8\xef\xbf\xbd"]);
}

#[test]
fn set_on_another_connection() {
    on_connection(|second| {
        on_connection(|first| {
            exists(second, &[b"shared"], b":0\r\n");
            set(first, b"shared", b"value");
            exists(second, &[b"shared"], b":1\r\n");
        });
    });
}

#[test]
fn no_key() {
    on_connection(|connection| {
        exchange(connection, b"*1\r\n$6\r\nEXISTS\r\n", COUNT_ERROR);
        exchange(connection, &request(&[b"eXiStS"]), COUNT_ERROR);
        exchange(connection, b"EXISTS\r\n", COUNT_ERROR);
        exchange(connection, b"PING\r\n", b"+PONG\r\n");
    });
}

#[test]
fn lower_and_mixed_case() {
    on_connection(|connection| {
        set(connection, b"letters", b"value");
        exchange(connection, &request(&[b"exists", b"letters"]), b":1\r\n");
        exchange(connection, &request(&[b"eXiStS", b"letters"]), b":1\r\n");
    });
}

#[test]
fn inline() {
    on_connection(|connection| {
        exchange(connection, b"EXISTS inline-1\r\n", b":0\r\n");
        set(connection, b"inline-1", b"one");
        set(connection, b"inline 2", b"two");
        exchange(connection, b"EXISTS inline-1\r\n", b":1\r\n");
        exchange(
            connection,
            b"exists inline-1 \"inline 2\" inline-3 inline-1\r\n",
            b":3\r\n",
        );
    });
}

#[test]
fn pipeline() {
    let requests = [
        request(&[b"EXISTS", b"pipeline"]),
        request(&[b"SET", b"pipeline", b"value"]),
        request(&[b"EXISTS", b"pipeline", b"pipeline"]),
        request(&[b"EXISTS"]),
        b"EXISTS pipeline\r\n".to_vec(),
        request(&[b"DEL", b"pipeline"]),
        request(&[b"EXISTS", b"pipeline"]),
    ];
    let replies = [
        b":0\r\n",
        OK,
        b":2\r\n",
        COUNT_ERROR,
        b":1\r\n",
        b":1\r\n",
        b":0\r\n",
    ];
    on_connection(|connection| exchange(connection, &requests.concat(), &replies.concat()));
}
