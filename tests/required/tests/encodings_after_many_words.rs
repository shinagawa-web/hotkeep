use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, bulk, on_connection, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);

fn expect(connection: &mut Connection, key: &str, name: &str) {
    println!("{key} {name}");
    let line = format!("OBJECT ENCODING {key}");
    run(connection, &line, &bulk(name.as_bytes()));
}

fn number(number: usize) -> Vec<u8> {
    format!(":{number}\r\n").into_bytes()
}

fn add(connection: &mut Connection, key: &str, first: &str, rest: &str, words: usize, new: usize) {
    let rest = format!(" {rest}").repeat(words - 1);
    run(
        connection,
        &format!("SADD {key} {first}{rest}"),
        &number(new),
    );
}

fn add_numbers(connection: &mut Connection, key: &str, count: usize) {
    let numbers = (0..count).map(|number| format!(" {number}"));
    let line = format!("SADD {key}{}", numbers.collect::<String>());
    run(connection, &line, &number(count));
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
fn many_equal_words_for_a_new_key() {
    on_connection(|connection| {
        for (first, rest, words, new, name) in [
            ("a", "a", 128, 1, "listpack"),
            ("a", "a", 129, 1, "hashtable"),
            ("a", "1", 128, 2, "listpack"),
            ("a", "1", 129, 2, "hashtable"),
            ("1", "a", 129, 2, "listpack"),
            ("1", "a", 512, 2, "listpack"),
            ("1", "a", 513, 2, "hashtable"),
            ("1", "1", 129, 1, "intset"),
            ("1", "1", 512, 1, "intset"),
            ("1", "1", 513, 1, "hashtable"),
        ] {
            let key = format!("{first}-{rest}-{words}");
            add(connection, &key, first, rest, words, new);
            expect(connection, &key, name);
        }
    });
}

#[test]
fn many_equal_words_for_numbers() {
    on_connection(|connection| {
        for (first, rest, words, new, name) in [
            ("a", "a", 129, 1, "listpack"),
            ("a", "a", 512, 1, "listpack"),
            ("a", "a", 513, 1, "hashtable"),
            ("1", "1", 512, 0, "intset"),
            ("1", "1", 513, 0, "hashtable"),
        ] {
            for count in [2, 100] {
                let key = format!("{count}-{first}-{words}");
                add_numbers(connection, &key, count);
                add(connection, &key, first, rest, words, new);
                expect(connection, &key, name);
            }
        }
    });
}

#[test]
fn many_equal_words_for_texts() {
    on_connection(|connection| {
        for (word, words, new, name) in [
            ("a", 128, 0, "listpack"),
            ("a", 129, 0, "hashtable"),
            ("1", 128, 1, "listpack"),
            ("1", 129, 1, "hashtable"),
        ] {
            let key = format!("texts-{word}-{words}");
            run(connection, &format!("SADD {key} a b"), b":2\r\n");
            add(connection, &key, word, word, words, new);
            expect(connection, &key, name);
        }
    });
}

#[test]
fn many_equal_words_after_a_text_left() {
    on_connection(|connection| {
        for (words, name) in [(128, "listpack"), (129, "hashtable")] {
            let key = format!("left-{words}");
            run(connection, &format!("SADD {key} 1 a"), b":2\r\n");
            run(connection, &format!("SREM {key} a"), b":1\r\n");
            add(connection, &key, "1", "1", words, 0);
            expect(connection, &key, name);
        }
    });
}

#[test]
fn many_equal_words_for_wide_texts() {
    on_connection(|connection| {
        let texts = (0..100).map(|number| format!(" {number:060}"));
        let line = format!("SADD wide{}", texts.collect::<String>());
        run(connection, &line, b":100\r\n");
        expect(connection, "wide", "listpack");
        add(connection, "wide", "a", "a", 128, 1);
        expect(connection, "wide", "listpack");
        add(connection, "wide", "a", "a", 129, 0);
        expect(connection, "wide", "hashtable");
    });
}

#[test]
fn a_hashtable_stays_when_members_go() {
    on_connection(|connection| {
        add(connection, "texts", "a", "b", 129, 2);
        run(connection, "SREM texts a", b":1\r\n");
        run(connection, "SADD texts 1", b":1\r\n");
        run(connection, "SREM texts b", b":1\r\n");
        expect(connection, "texts", "hashtable");
        add(connection, "numbers", "1", "2", 513, 2);
        run(connection, "SREM numbers 1", b":1\r\n");
        expect(connection, "numbers", "hashtable");
        run(connection, "SADD numbers 70000 3", b":2\r\n");
        expect(connection, "numbers", "hashtable");
        run(connection, "SREM numbers 2 3", b":2\r\n");
        run(connection, "SADD numbers a", b":1\r\n");
        run(connection, "SREM numbers 70000", b":1\r\n");
        expect(connection, "numbers", "hashtable");
        run(connection, "SMEMBERS numbers", b"*1\r\n$1\r\na\r\n");
    });
}

#[test]
fn an_emptied_set_starts_again() {
    on_connection(|connection| {
        for (word, words, name) in [("a", 129, "listpack"), ("1", 513, "intset")] {
            add(connection, "emptied", word, word, words, 1);
            expect(connection, "emptied", "hashtable");
            run(connection, &format!("SREM emptied {word}"), b":1\r\n");
            run(connection, &format!("SADD emptied {word}"), b":1\r\n");
            expect(connection, "emptied", name);
            run(connection, "DEL emptied", b":1\r\n");
        }
    });
}

#[test]
fn copies_stay_and_restored_sets_start_again() {
    on_connection(|connection| {
        for (word, words, name) in [("a", 129, "listpack"), ("1", 513, "intset")] {
            add(connection, word, word, word, words, 1);
            run(connection, &format!("COPY {word} {word}-copy"), b":1\r\n");
            expect(connection, &format!("{word}-copy"), "hashtable");
            run(connection, &format!("RENAME {word} {word}-new"), OK);
            expect(connection, &format!("{word}-new"), "hashtable");
            restore(
                connection,
                &format!("{word}-new"),
                &format!("{word}-restored"),
            );
            expect(connection, &format!("{word}-restored"), name);
        }
    });
}

#[test]
fn saved_sets_start_again() {
    let server = start_server();
    let mut connection = server.connect("");
    add(&mut connection, "texts", "a", "a", 129, 1);
    add(&mut connection, "numbers", "1", "1", 513, 1);
    expect(&mut connection, "texts", "hashtable");
    expect(&mut connection, "numbers", "hashtable");
    run(&mut connection, "SAVE", OK);
    server.kill();
    server.start_again();
    let mut connection = server.connect("");
    expect(&mut connection, "texts", "listpack");
    expect(&mut connection, "numbers", "intset");
}

#[test]
fn a_replica_gets_the_same_command() {
    let (first, second) = (start_server(), start_server());
    let mut primary = first.connect("primary: ");
    let mut replica = second.connect("replica: ");
    add(&mut primary, "before", "a", "a", 129, 1);
    run(&mut primary, "SADD texts a", b":1\r\n");
    run(&mut primary, "SADD numbers 1", b":1\r\n");
    let follow = format!("REPLICAOF 127.0.0.1 {}", first.port());
    run(&mut replica, &follow, OK);
    wait_for(&mut replica, "before");
    add(&mut primary, "texts", "b", "b", 129, 1);
    add(&mut primary, "numbers", "2", "2", 513, 1);
    run(&mut primary, "SET last 1", OK);
    wait_for(&mut replica, "last");
    expect(&mut replica, "before", "listpack");
    expect(&mut replica, "texts", "hashtable");
    expect(&mut replica, "numbers", "hashtable");
}

fn wait_for(connection: &mut Connection, key: &str) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        connection.send(&request(&[b"EXISTS", key.as_bytes()]));
        if connection.receive_exactly(4) == b":1\r\n" {
            return;
        }
        assert!(Instant::now() < deadline, "the replica has no {key}");
        sleep(PAUSE);
    }
}
