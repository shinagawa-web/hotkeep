use support::{array, bulk, exchange, get, key, on_connection, request, run, set, set_many};

const MANY: usize = 100_000;

fn append(connection: &mut support::Connection, key: &[u8], added: &[u8], length: usize) {
    let reply = format!(":{length}\r\n");
    exchange(
        connection,
        &request(&[b"APPEND", key, added]),
        reply.as_bytes(),
    );
}

#[test]
fn keeps_pairs_of_every_short_length() {
    on_connection(|connection| {
        for (key, text) in (0..=24).flat_map(|key| (0..=24).map(move |text| (key, text))) {
            let name = vec![key as u8; key];
            let value: Vec<_> = (0..text as u8).collect();
            set(connection, &name, &value);
            get(connection, &name, &bulk(&value));
            exchange(connection, &request(&[b"DEL", &name]), b":1\r\n");
            get(connection, &name, b"$-1\r\n");
        }
    });
}

#[test]
fn a_text_grows_byte_by_byte_and_becomes_short_again() {
    on_connection(|connection| {
        for name in [&b"grows"[..], b"grows-with-a-longer-key", b"\0grows\0"] {
            let mut value = Vec::new();
            for byte in 0..30 {
                value.push(byte);
                append(connection, name, &[byte], value.len());
                get(connection, name, &bulk(&value));
            }
            for length in [16, 30, 0, 17, 14] {
                set(connection, name, &value[..length]);
                get(connection, name, &bulk(&value[..length]));
            }
        }
    });
}

#[test]
fn changes_a_short_text_in_place() {
    on_connection(|connection| {
        run(connection, "SET place 98", b"+OK\r\n");
        run(connection, "INCR place", b":99\r\n");
        run(connection, "INCR place", b":100\r\n");
        run(connection, "SETRANGE place 1 xyz", b":4\r\n");
        run(connection, "GET place", b"$4\r\n1xyz\r\n");
        run(connection, "SETRANGE place 20 end", b":23\r\n");
        run(connection, "GETRANGE place 0 3", b"$4\r\n1xyz\r\n");
        run(connection, "SETBIT place 7 0", b":1\r\n");
        run(connection, "GETRANGE place 0 3", b"$4\r\n0xyz\r\n");
    });
}

#[test]
fn moves_and_copies_short_texts() {
    on_connection(|connection| {
        run(connection, "SET from-a text", b"+OK\r\n");
        run(connection, "COPY from-a from-b", b":1\r\n");
        run(
            connection,
            "RENAME from-a a-name-that-is-longer-than-a-row",
            b"+OK\r\n",
        );
        run(
            connection,
            "RENAME a-name-that-is-longer-than-a-row from-a",
            b"+OK\r\n",
        );
        run(
            connection,
            "MGET from-a from-b",
            b"*2\r\n$4\r\ntext\r\n$4\r\ntext\r\n",
        );
        run(
            connection,
            "HSET from-a field value",
            b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n",
        );
        run(connection, "DEL from-b", b":1\r\n");
        run(connection, "HSET from-b field value", b":1\r\n");
        run(connection, "HGET from-b field", b"$5\r\nvalue\r\n");
        run(connection, "SET from-b text", b"+OK\r\n");
        run(connection, "GET from-b", b"$4\r\ntext\r\n");
    });
}

#[test]
fn reads_short_and_long_texts_among_many_keys() {
    on_connection(|connection| {
        set_many(connection, "long", 0..MANY, 40);
        set_many(connection, "s", 0..MANY, 8);
        for (name, size) in [("long", 40), ("s", 8)] {
            let keys: Vec<_> = (0..100).map(|number| key(name, number)).collect();
            let words: Vec<_> = [&b"MGET"[..]]
                .into_iter()
                .chain(keys.iter().map(Vec::as_slice))
                .collect();
            let values = vec![vec![b'v'; size]; 100];
            exchange(connection, &request(&words), &array(&values));
        }
    });
}
