use support::{
    MISSING, OK, bulk, check, exchange, expect_fields, get, hgetall, on_connection, request, run,
};

const NO_FIELDS: &[(&str, &str)] = &[];

#[test]
fn missing_key() {
    check(&[
        ("HGET hash-missing a", MISSING),
        ("HMGET hash-missing a b a", b"*3\r\n$-1\r\n$-1\r\n$-1\r\n"),
        ("HGETALL hash-missing", b"*0\r\n"),
        ("HDEL hash-missing a b", b":0\r\n"),
        ("HEXISTS hash-missing a", b":0\r\n"),
        ("HLEN hash-missing", b":0\r\n"),
        ("EXISTS hash-missing", b":0\r\n"),
    ]);
}

#[test]
fn missing_field() {
    check(&[
        ("HSET hash-other a 1", b":1\r\n"),
        ("HGET hash-other b", MISSING),
        ("HGET hash-other A", MISSING),
        ("HMGET hash-other b", b"*1\r\n$-1\r\n"),
        ("HEXISTS hash-other b", b":0\r\n"),
        ("HDEL hash-other b", b":0\r\n"),
        ("HLEN hash-other", b":1\r\n"),
    ]);
}

#[test]
fn present_field() {
    check(&[
        ("HSET hash-present a one", b":1\r\n"),
        ("HGET hash-present a", b"$3\r\none\r\n"),
        ("HMGET hash-present a", b"*1\r\n$3\r\none\r\n"),
        ("HGETALL hash-present", b"*2\r\n$1\r\na\r\n$3\r\none\r\n"),
        ("HEXISTS hash-present a", b":1\r\n"),
        ("HLEN hash-present", b":1\r\n"),
        ("EXISTS hash-present", b":1\r\n"),
        ("HDEL hash-present a", b":1\r\n"),
        ("HGET hash-present a", MISSING),
    ]);
}

#[test]
fn hset_counts_new_fields() {
    on_connection(|connection| {
        run(connection, "HSET hash-count a 1 b 2 c 3", b":3\r\n");
        run(connection, "HSET hash-count a 4 d 5", b":1\r\n");
        run(connection, "HSET hash-count a 6 b 7", b":0\r\n");
        run(connection, "HLEN hash-count", b":4\r\n");
        let fields = [("a", "6"), ("b", "7"), ("c", "3"), ("d", "5")];
        hgetall(connection, b"hash-count", &fields);
    });
}

#[test]
fn hset_with_a_field_named_twice() {
    on_connection(|connection| {
        run(connection, "HSET hash-twice a 1 b 2 a 3", b":2\r\n");
        hgetall(connection, b"hash-twice", &[("a", "3"), ("b", "2")]);
        run(connection, "HSET hash-twice a 4 a 5", b":0\r\n");
        hgetall(connection, b"hash-twice", &[("a", "5"), ("b", "2")]);
    });
}

#[test]
fn replaced_values() {
    check(&[
        ("HSET hash-replace a first", b":1\r\n"),
        ("HSET hash-replace a first", b":0\r\n"),
        ("HSET hash-replace a no", b":0\r\n"),
        ("HGET hash-replace a", b"$2\r\nno\r\n"),
        ("HSET hash-replace a much-longer", b":0\r\n"),
        ("HGET hash-replace a", b"$11\r\nmuch-longer\r\n"),
        ("HLEN hash-replace", b":1\r\n"),
    ]);
}

#[test]
fn hmget_with_missing_and_repeated_fields() {
    check(&[
        ("HSET hash-hmget a 1 b 2", b":2\r\n"),
        (
            "HMGET hash-hmget b none a b",
            b"*4\r\n$1\r\n2\r\n$-1\r\n$1\r\n1\r\n$1\r\n2\r\n",
        ),
    ]);
}

#[test]
fn hdel_with_several_and_repeated_fields() {
    on_connection(|connection| {
        run(connection, "HSET hash-hdel a 1 b 2 c 3 d 4", b":4\r\n");
        run(connection, "HDEL hash-hdel a none a b", b":2\r\n");
        run(connection, "HLEN hash-hdel", b":2\r\n");
        hgetall(connection, b"hash-hdel", &[("c", "3"), ("d", "4")]);
        run(connection, "HSET hash-hdel a 5", b":1\r\n");
        run(connection, "HGET hash-hdel a", b"$1\r\n5\r\n");
    });
}

#[test]
fn the_key_goes_with_its_last_field() {
    on_connection(|connection| {
        run(connection, "HSET hash-last a 1 b 2", b":2\r\n");
        run(connection, "HDEL hash-last a", b":1\r\n");
        run(connection, "EXISTS hash-last", b":1\r\n");
        run(connection, "HDEL hash-last b a", b":1\r\n");
        run(connection, "EXISTS hash-last", b":0\r\n");
        run(connection, "HLEN hash-last", b":0\r\n");
        hgetall(connection, b"hash-last", NO_FIELDS);
        run(connection, "SET hash-last value NX", OK);
        run(connection, "GET hash-last", b"$5\r\nvalue\r\n");
    });
}

#[test]
fn hashes_of_different_keys() {
    check(&[
        ("HSET hash-first a 1", b":1\r\n"),
        ("HSET hash-second a 2", b":1\r\n"),
        ("HDEL hash-first a", b":1\r\n"),
        ("HGET hash-second a", b"$1\r\n2\r\n"),
    ]);
}

#[test]
fn empty_names_and_values() {
    on_connection(|connection| {
        let set = request(&[b"HSET", b"", b"", b"", b"a", b""]);
        exchange(connection, &set, b":2\r\n");
        exchange(connection, &request(&[b"HGET", b"", b""]), &bulk(b""));
        exchange(connection, &request(&[b"HGET", b"", b"a"]), &bulk(b""));
        exchange(connection, &request(&[b"HEXISTS", b"", b""]), b":1\r\n");
        hgetall(connection, b"", &[("", ""), ("a", "")]);
        exchange(connection, &request(&[b"HDEL", b"", b""]), b":1\r\n");
        hgetall(connection, b"", &[("a", "")]);
    });
}

#[test]
fn binary_names_and_values() {
    let every: Vec<u8> = (0..=255).collect();
    let fields: [(&[u8], &[u8]); 5] = [
        (&every, b"$-1\r\n"),
        (b"zero", b"none"),
        (b"zero\0a", b"\0"),
        (b"zero\0b", &every),
        (b"\xff\r\n", b"\xfe\x80\r\n"),
    ];
    on_connection(|connection| {
        for (field, value) in fields {
            let set = request(&[b"HSET", b"hash-binary", field, value]);
            exchange(connection, &set, b":1\r\n");
        }
        for (field, value) in fields {
            let get = request(&[b"HGET", b"hash-binary", field]);
            exchange(connection, &get, &bulk(value));
        }
        hgetall(connection, b"hash-binary", &fields);
        let missing = request(&[b"HGET", b"hash-binary", b"zero\0c"]);
        exchange(connection, &missing, MISSING);
    });
}

#[test]
fn small_letters() {
    check(&[
        ("hset hash-small A 1 a 2", b":2\r\n"),
        ("hget hash-small A", b"$1\r\n1\r\n"),
        ("hmget hash-small a", b"*1\r\n$1\r\n2\r\n"),
        ("hexists hash-small a", b":1\r\n"),
        ("hincrby hash-small a 1", b":3\r\n"),
        ("hdel hash-small A", b":1\r\n"),
        ("hlen hash-small", b":1\r\n"),
        ("hGetAll hash-small", b"*2\r\n$1\r\na\r\n$1\r\n3\r\n"),
    ]);
}

#[test]
fn inline() {
    on_connection(|connection| {
        exchange(connection, b"HSET hash-inline a 1\r\n", b":1\r\n");
        exchange(connection, b"HGET hash-inline a\r\n", b"$1\r\n1\r\n");
    });
}

#[test]
fn on_another_connection() {
    on_connection(|connection| run(connection, "HSET hash-shared a 1", b":1\r\n"));
    on_connection(|connection| hgetall(connection, b"hash-shared", &[("a", "1")]));
}

#[test]
fn replies_after_hello_3() {
    let end = bulk(b"end of hello");
    on_connection(|connection| {
        connection.send(&request(&[b"HELLO", b"3"]));
        connection.send(&request(&[b"PING", b"end of hello"]));
        let mut reply = Vec::new();
        while !reply.ends_with(&end) {
            reply.extend(connection.receive_exactly(1));
        }
        run(connection, "HSET hash-map a 1 b 2", b":2\r\n");
        run(connection, "HGET hash-map a", b"$1\r\n1\r\n");
        run(connection, "HGET hash-map c", b"_\r\n");
        run(connection, "HGET hash-map-missing a", b"_\r\n");
        run(connection, "HMGET hash-map a c", b"*2\r\n$1\r\n1\r\n_\r\n");
        run(connection, "HMGET hash-map-missing a", b"*1\r\n_\r\n");
        run(connection, "HGETALL hash-map-missing", b"%0\r\n");
        run(connection, "HEXISTS hash-map a", b":1\r\n");
        run(connection, "HLEN hash-map", b":2\r\n");
        connection.send(&request(&[b"HGETALL", b"hash-map"]));
        expect_fields(connection, b"%2\r\n", &[("a", "1"), ("b", "2")]);
        run(connection, "HDEL hash-map a b", b":2\r\n");
        get(connection, b"hash-map", b"_\r\n");
    });
}
