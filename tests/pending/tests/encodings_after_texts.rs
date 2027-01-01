use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, bulk, on_connection, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);
const WIDE: usize = 1_000_000_000_000_000_000;

fn expect(connection: &mut Connection, key: &str, name: &str) {
    println!("{key} {name}");
    let line = format!("OBJECT ENCODING {key}");
    run(connection, &line, &bulk(name.as_bytes()));
}

fn number(number: usize) -> Vec<u8> {
    format!(":{number}\r\n").into_bytes()
}

fn long() -> String {
    "x".repeat(65)
}

fn change(connection: &mut Connection, command: &str, key: &str, first: usize, count: usize) {
    let numbers = (first..first + count).map(|number| format!(" {number}"));
    let line = format!("{command} {key}{}", numbers.collect::<String>());
    run(connection, &line, &number(count));
}

fn hold(connection: &mut Connection, key: &str, count: usize, text: &str) {
    change(connection, "SADD", key, 0, count);
    run(connection, &format!("SADD {key} {text}"), &number(1));
    run(connection, &format!("SREM {key} {text}"), &number(1));
}

fn receive_bulk(connection: &mut Connection) -> Vec<u8> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n") {
        head.extend(connection.receive_exactly(1));
    }
    let size = str::from_utf8(&head[1..head.len() - 2]).unwrap();
    let mut bytes = connection.receive_exactly(size.parse::<usize>().unwrap() + 2);
    bytes.truncate(bytes.len() - 2);
    bytes
}

fn restore(connection: &mut Connection, from: &str, to: &str) {
    connection.send(&request(&[b"DUMP", from.as_bytes()]));
    let bytes = receive_bulk(connection);
    connection.send(&request(&[b"RESTORE", to.as_bytes(), b"0", &bytes]));
    connection.expect_reply(OK);
}

#[test]
fn numbers_keep_the_encoding_after_a_text() {
    on_connection(|connection| {
        for (count, name) in [
            (1, "listpack"),
            (100, "listpack"),
            (127, "listpack"),
            (128, "hashtable"),
            (512, "hashtable"),
        ] {
            let key = format!("short-{count}");
            change(connection, "SADD", &key, 0, count);
            expect(connection, &key, "intset");
            run(connection, &format!("SADD {key} a"), b":1\r\n");
            expect(connection, &key, name);
            run(connection, &format!("SREM {key} a"), b":1\r\n");
            expect(connection, &key, name);
            run(connection, &format!("SADD {key} 1000"), b":1\r\n");
            change(connection, "SREM", &key, 0, count);
            expect(connection, &key, name);
        }
    });
}

#[test]
fn numbers_stay_a_hashtable_after_a_long_text() {
    on_connection(|connection| {
        for count in [1, 3, 127, 300] {
            let key = format!("long-{count}");
            hold(connection, &key, count, &long());
            expect(connection, &key, "hashtable");
            change(connection, "SADD", &key, 1000, 1);
            expect(connection, &key, "hashtable");
        }
    });
}

#[test]
fn texts_stay_a_hashtable_after_a_long_text() {
    on_connection(|connection| {
        let line = format!("SADD texts a b {}", long());
        run(connection, &line, b":3\r\n");
        run(connection, &format!("SREM texts {}", long()), b":1\r\n");
        expect(connection, "texts", "hashtable");
    });
}

#[test]
fn a_set_that_was_empty_starts_again() {
    on_connection(|connection| {
        hold(connection, "emptied", 1, "a");
        expect(connection, "emptied", "listpack");
        run(connection, "SREM emptied 0", b":1\r\n");
        run(connection, "SADD emptied 1", b":1\r\n");
        expect(connection, "emptied", "intset");
    });
}

#[test]
fn more_numbers_after_a_text() {
    on_connection(|connection| {
        hold(connection, "more", 1, "a");
        change(connection, "SADD", "more", WIDE, 99);
        expect(connection, "more", "listpack");
        change(connection, "SADD", "more", 1, 28);
        expect(connection, "more", "listpack");
        restore(connection, "more", "more-restored");
        expect(connection, "more-restored", "listpack");
        change(connection, "SADD", "more", 29, 1);
        expect(connection, "more", "hashtable");
        change(connection, "SREM", "more", 1, 29);
        expect(connection, "more", "hashtable");
        run(connection, "SADD more b", b":1\r\n");
        expect(connection, "more", "hashtable");
    });
}

#[test]
fn more_numbers_after_a_long_text() {
    on_connection(|connection| {
        hold(connection, "wide", 1, &long());
        change(connection, "SADD", "wide", WIDE, 99);
        expect(connection, "wide", "hashtable");
        change(connection, "SREM", "wide", WIDE, 90);
        run(connection, "SADD wide b", b":1\r\n");
        expect(connection, "wide", "hashtable");
    });
}

#[test]
fn numbers_of_many_sizes_after_a_text() {
    on_connection(|connection| {
        let line = "SADD sizes 1 2 3 4 5 6 7 8 9 9223372036854775807";
        run(connection, line, b":10\r\n");
        expect(connection, "sizes", "intset");
        run(connection, "SADD sizes a", b":1\r\n");
        run(connection, "SREM sizes a", b":1\r\n");
        expect(connection, "sizes", "listpack");
    });
}

#[test]
fn texts_that_are_moved_or_popped() {
    on_connection(|connection| {
        run(connection, "SADD from 1 a", b":2\r\n");
        run(connection, "SADD to 2", b":1\r\n");
        run(connection, "SMOVE from to a", b":1\r\n");
        expect(connection, "from", "listpack");
        expect(connection, "to", "listpack");
        pop_until_numbers_are_left(connection, "to");
        expect(connection, "to", "listpack");
    });
}

fn pop_until_numbers_are_left(connection: &mut Connection, key: &str) {
    let line = format!("SADD {key} 2");
    loop {
        connection.send(&request(&[b"SPOP", key.as_bytes()]));
        if receive_bulk(connection) == b"a" {
            return;
        }
        run(connection, &line, b":1\r\n");
    }
}

#[test]
fn copies_keep_the_encoding() {
    on_connection(|connection| {
        for (key, count, name) in [("small", 3, "listpack"), ("large", 300, "hashtable")] {
            hold(connection, key, count, "a");
            run(connection, &format!("COPY {key} {key}-copy"), b":1\r\n");
            expect(connection, &format!("{key}-copy"), name);
            run(connection, &format!("RENAME {key} {key}-new"), OK);
            expect(connection, &format!("{key}-new"), name);
            let line = format!("SUNIONSTORE {key}-union {key}-new");
            run(connection, &line, &number(count));
            expect(connection, &format!("{key}-union"), "intset");
        }
    });
}

#[test]
fn restored_sets() {
    on_connection(|connection| {
        for (key, count, name) in [("few", 3, "listpack"), ("lots", 300, "intset")] {
            hold(connection, key, count, "a");
            restore(connection, key, &format!("{key}-restored"));
            expect(connection, &format!("{key}-restored"), name);
        }
        hold(connection, "held-long", 3, &long());
        restore(connection, "held-long", "long-restored");
        expect(connection, "long-restored", "intset");
    });
}

#[test]
fn a_text_after_many_numbers_left() {
    on_connection(|connection| {
        change(connection, "SADD", "left", 0, 200);
        change(connection, "SREM", "left", 3, 197);
        run(connection, "SADD left a", b":1\r\n");
        restore(connection, "left", "left-with-a");
        expect(connection, "left-with-a", "listpack");
        run(connection, "SREM left a", b":1\r\n");
        expect(connection, "left", "listpack");
        restore(connection, "left", "left-restored");
        expect(connection, "left-restored", "listpack");
    });
}

#[test]
fn saved_sets_keep_the_encoding() {
    let server = start_server();
    let mut connection = server.connect("");
    hold(&mut connection, "small", 3, "a");
    hold(&mut connection, "large", 300, "a");
    change(&mut connection, "SADD", "numbers", 0, 3);
    run(&mut connection, "SAVE", OK);
    server.kill();
    server.start_again();
    let mut connection = server.connect("");
    expect(&mut connection, "small", "listpack");
    expect(&mut connection, "large", "intset");
    expect(&mut connection, "numbers", "intset");
}

#[test]
fn a_new_replica_keeps_the_encoding() {
    let (first, second) = (start_server(), start_server());
    let mut primary = first.connect("primary: ");
    let mut replica = second.connect("replica: ");
    hold(&mut primary, "before", 3, "a");
    let follow = format!("REPLICAOF 127.0.0.1 {}", first.port());
    run(&mut replica, &follow, OK);
    hold(&mut primary, "after", 3, "a");
    run(&mut primary, "SET last 1", OK);
    let deadline = Instant::now() + PATIENCE;
    while !is_there(&mut replica, "last") {
        assert!(Instant::now() < deadline, "the replica has no copy");
        sleep(PAUSE);
    }
    expect(&mut replica, "before", "listpack");
    expect(&mut replica, "after", "listpack");
}

fn is_there(connection: &mut Connection, key: &str) -> bool {
    connection.send(&request(&[b"EXISTS", key.as_bytes()]));
    connection.receive_exactly(4) == b":1\r\n"
}
