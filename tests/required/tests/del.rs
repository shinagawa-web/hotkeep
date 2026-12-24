use support::{Connection, MISSING, OK, bulk, exchange, get, on_connection, request, set};

fn del(connection: &mut Connection, keys: &[&[u8]], reply: &[u8]) {
    let arguments = [&[b"DEL".as_slice()], keys].concat();
    exchange(connection, &request(&arguments), reply);
}

fn check_others_stay(deleted: &[u8], others: &[&[u8]]) {
    on_connection(|connection| {
        set(connection, deleted, b"deleted");
        for other in others {
            set(connection, other, other);
        }
        del(connection, &[deleted], b":1\r\n");
        get(connection, deleted, MISSING);
        for other in others {
            get(connection, other, &bulk(other));
        }
    });
}

#[test]
fn existing_key() {
    on_connection(|connection| {
        exchange(
            connection,
            b"*3\r\n$3\r\nSET\r\n$5\r\nplain\r\n$5\r\nvalue\r\n",
            b"+OK\r\n",
        );
        exchange(connection, b"*2\r\n$3\r\nDEL\r\n$5\r\nplain\r\n", b":1\r\n");
        exchange(
            connection,
            b"*2\r\n$3\r\nGET\r\n$5\r\nplain\r\n",
            b"$-1\r\n",
        );
    });
}

#[test]
fn missing_key() {
    on_connection(|connection| del(connection, &[b"never-set"], b":0\r\n"));
}

#[test]
fn same_key_a_second_time() {
    on_connection(|connection| {
        set(connection, b"second-time", b"value");
        del(connection, &[b"second-time"], b":1\r\n");
        del(connection, &[b"second-time"], b":0\r\n");
    });
}

#[test]
fn several_existing_keys() {
    on_connection(|connection| {
        set(connection, b"several-1", b"one");
        set(connection, b"several-2", b"two");
        set(connection, b"several-3", b"three");
        del(
            connection,
            &[b"several-1", b"several-2", b"several-3"],
            b":3\r\n",
        );
        get(connection, b"several-1", MISSING);
        get(connection, b"several-2", MISSING);
        get(connection, b"several-3", MISSING);
    });
}

#[test]
fn existing_and_missing_keys() {
    on_connection(|connection| {
        set(connection, b"mixed-2", b"two");
        set(connection, b"mixed-4", b"four");
        del(
            connection,
            &[b"mixed-1", b"mixed-2", b"mixed-3", b"mixed-4"],
            b":2\r\n",
        );
        get(connection, b"mixed-1", MISSING);
        get(connection, b"mixed-2", MISSING);
        get(connection, b"mixed-3", MISSING);
        get(connection, b"mixed-4", MISSING);
    });
}

#[test]
fn same_key_twice() {
    on_connection(|connection| {
        set(connection, b"twice", b"value");
        del(connection, &[b"twice", b"twice"], b":1\r\n");
        get(connection, b"twice", MISSING);
    });
}

#[test]
fn keys_that_differ_in_case_stay() {
    check_others_stay(b"Case", &[b"case", b"CASE"]);
}

#[test]
fn keys_that_differ_after_line_break_stay() {
    check_others_stay(b"line\r\na", &[b"line", b"line\r\nb"]);
}

#[test]
fn keys_that_differ_after_zero_byte_stay() {
    check_others_stay(b"zero\0a", &[b"zero", b"zero\0b"]);
}

#[test]
fn keys_that_differ_in_bytes_not_utf8_stay() {
    check_others_stay(b"utf8\xff", &[b"utf8\xfe", b"utf8\xef\xbf\xbd"]);
}

#[test]
fn empty_value() {
    on_connection(|connection| {
        set(connection, b"empty-value", b"");
        del(connection, &[b"empty-value"], b":1\r\n");
        get(connection, b"empty-value", MISSING);
    });
}

#[test]
fn empty_key() {
    on_connection(|connection| {
        set(connection, b"", b"value of the empty key");
        del(connection, &[b""], b":1\r\n");
        get(connection, b"", MISSING);
    });
}

#[test]
fn set_again() {
    on_connection(|connection| {
        set(connection, b"again", b"old");
        del(connection, &[b"again"], b":1\r\n");
        set(connection, b"again", b"new");
        get(connection, b"again", b"$3\r\nnew\r\n");
    });
}

#[test]
fn deleted_on_another_connection() {
    on_connection(|second| {
        on_connection(|first| {
            set(first, b"shared", b"value");
            get(second, b"shared", b"$5\r\nvalue\r\n");
            del(first, &[b"shared"], b":1\r\n");
            get(second, b"shared", MISSING);
            del(second, &[b"shared"], b":0\r\n");
        });
    });
}

#[test]
fn many_keys() {
    let keys: Vec<String> = (0..1000).map(|number| format!("many-{number}")).collect();
    let keys: Vec<&[u8]> = keys.iter().map(|key| key.as_bytes()).collect();
    on_connection(|connection| {
        for key in keys.iter().step_by(2) {
            set(connection, key, b"value");
        }
        del(connection, &keys, b":500\r\n");
        for key in &keys {
            get(connection, key, MISSING);
        }
    });
}

#[test]
fn lower_case() {
    on_connection(|connection| {
        set(connection, b"lower-case", b"value");
        exchange(connection, &request(&[b"del", b"lower-case"]), b":1\r\n");
        get(connection, b"lower-case", MISSING);
    });
}

#[test]
fn mixed_case() {
    on_connection(|connection| {
        set(connection, b"mixed-case", b"value");
        exchange(connection, &request(&[b"dEl", b"mixed-case"]), b":1\r\n");
        get(connection, b"mixed-case", MISSING);
    });
}

#[test]
fn inline_one_key() {
    on_connection(|connection| {
        exchange(connection, b"SET inline-one value\r\n", OK);
        exchange(connection, b"DEL inline-one\r\n", b":1\r\n");
        exchange(connection, b"GET inline-one\r\n", MISSING);
    });
}

#[test]
fn inline_several_keys() {
    on_connection(|connection| {
        set(connection, b"inline-1", b"one");
        set(connection, b"inline-2", b"two");
        exchange(connection, b"DEL inline-1 inline-2 inline-3\r\n", b":2\r\n");
        get(connection, b"inline-1", MISSING);
        get(connection, b"inline-2", MISSING);
    });
}
