use support::{Connection, OK, OwnServer, bulk, exchange, request, run, start_server};

const DAMAGED: &str = "DUMP payload version or checksum are wrong";
const NO_LIBRARY: &str = "given type is not a function";
const CUT: &str = "Failed loading library payload";
const NOT_FOUND: &[u8] = b"-ERR Function not found\r\n";
const NONE: &[u8] = b"Q\x00\xfbn(\xa2l\xb2,\xa7";
const ONE: &[u8] = b"\xf5@F#!lua name=one\nredis.register_function('one', function() return 1 end)\
    Q\x00\xd0\xacFw\xe8\xdb\x9c\xa3";
const TWO: &[u8] = b"\xf5@F#!lua name=one\nredis.register_function('one', function() return 1 end)\
    \xf5@F#!lua name=two\nredis.register_function('two', function() return 2 end)\
    Q\x00\x00\xe8\x0ez\x0fQ\xe4Z";
const LONG: &[u8] = b"\xf5\xc3@[C@\x1b#!lua name=long\n-- again and\x80\t\xe0\xff\x12\xe1\xff\t\
    \xe1\xcd\t\x18redis.register_function('C\x15\x02', \xe0\x00\x10\x0e) return 3 end)\
    Q\x00\x9d'U\xa3\xdcN$\xc8";
const POLYNOMIAL: u64 = 0xad93d23594c935a9;

fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |sum, byte| {
        (0..8).fold(sum ^ u64::from(*byte), |sum, _| {
            (sum >> 1) ^ ((sum & 1) * POLYNOMIAL.reverse_bits())
        })
    })
}

fn with_version(content: &[u8], version: u16) -> Vec<u8> {
    let content = [content, &version.to_le_bytes()].concat();
    let sum = checksum(&content).to_le_bytes();
    [&content[..], &sum].concat()
}

fn dumped(libraries: &[&[u8]]) -> Vec<u8> {
    with_version(&libraries.concat(), 81)
}

fn write(text: &str) -> Vec<u8> {
    let length = (text.len() as u16 | 0x4000).to_be_bytes();
    [&[0xf5][..], &length, text.as_bytes()].concat()
}

fn library(name: &str, function: &str, value: u8) -> String {
    let code = format!("redis.register_function('{function}', function() return {value} end)");
    format!("#!lua name={name}\n{code}")
}

fn start() -> (OwnServer, Connection) {
    let server = start_server();
    let connection = server.connect("");
    (server, connection)
}

fn load(connection: &mut Connection, name: &str, value: u8) {
    let code = library(name, name, value);
    let words = [&b"FUNCTION"[..], b"LOAD", code.as_bytes()];
    exchange(connection, &request(&words), &bulk(name.as_bytes()));
}

fn restore(connection: &mut Connection, bytes: &[u8], policy: &str, reply: &[u8]) {
    let words = [&b"FUNCTION"[..], b"RESTORE", bytes, policy.as_bytes()];
    let count = words.len() - usize::from(policy.is_empty());
    exchange(connection, &request(&words[..count]), reply);
}

fn refuse(connection: &mut Connection, bytes: &[u8], policy: &str, error: &str) {
    let reply = format!("-ERR {error}\r\n");
    restore(connection, bytes, policy, reply.as_bytes());
}

fn expect_value(connection: &mut Connection, function: &str, value: u8) {
    let reply = format!(":{value}\r\n");
    run(connection, &format!("FCALL {function} 0"), reply.as_bytes());
}

fn expect_missing(connection: &mut Connection, function: &str) {
    run(connection, &format!("FCALL {function} 0"), NOT_FOUND);
}

fn with_old_libraries(exchanges: impl FnOnce(&mut Connection)) {
    let (_server, mut connection) = start();
    load(&mut connection, "old", 8);
    load(&mut connection, "one", 9);
    exchanges(&mut connection);
}

fn expect_old_libraries(connection: &mut Connection) {
    expect_value(connection, "old", 8);
    expect_value(connection, "one", 9);
    expect_missing(connection, "two");
}

#[test]
fn no_libraries_are_restored() {
    with_old_libraries(|connection| {
        for policy in ["", "APPEND", "REPLACE"] {
            restore(connection, NONE, policy, OK);
            expect_old_libraries(connection);
        }
        restore(connection, NONE, "FLUSH", OK);
        run(connection, "FUNCTION LIST", b"*0\r\n");
    });
}

#[test]
fn one_library_is_restored() {
    let (_server, mut connection) = start();
    restore(&mut connection, ONE, "", OK);
    expect_value(&mut connection, "one", 1);
    let code = library("one", "one", 1);
    let list = [
        b"*1\r\n*8\r\n$12\r\nlibrary_name\r\n$3\r\none\r\n$6\r\nengine\r\n$3\r\nLUA\r\n\
            $9\r\nfunctions\r\n*1\r\n*6\r\n$4\r\nname\r\n$3\r\none\r\n\
            $11\r\ndescription\r\n$-1\r\n$5\r\nflags\r\n*0\r\n$12\r\nlibrary_code\r\n",
        &*bulk(code.as_bytes()),
    ];
    run(&mut connection, "FUNCTION LIST WITHCODE", &list.concat());
}

#[test]
fn two_libraries_are_restored() {
    let (_server, mut connection) = start();
    restore(&mut connection, TWO, "", OK);
    expect_value(&mut connection, "one", 1);
    expect_value(&mut connection, "two", 2);
}

#[test]
fn long_packed_library_is_restored() {
    let (_server, mut connection) = start();
    restore(&mut connection, LONG, "", OK);
    expect_value(&mut connection, "long", 3);
}

#[test]
fn append_keeps_the_libraries_that_are_there() {
    with_old_libraries(|connection| {
        for policy in ["", "APPEND"] {
            refuse(connection, TWO, policy, "Library one already exists");
            expect_old_libraries(connection);
        }
        run(connection, "FUNCTION DELETE one", OK);
        restore(connection, TWO, "append", OK);
        for (function, value) in [("old", 8), ("one", 1), ("two", 2)] {
            expect_value(connection, function, value);
        }
    });
}

#[test]
fn replace_changes_the_libraries_that_are_there() {
    with_old_libraries(|connection| {
        restore(connection, TWO, "REPLACE", OK);
        for (function, value) in [("old", 8), ("one", 1), ("two", 2)] {
            expect_value(connection, function, value);
        }
    });
}

#[test]
fn replaced_libraries_exchange_their_functions() {
    with_old_libraries(|connection| {
        let (old, one) = (library("old", "one", 1), library("one", "old", 2));
        let bytes = dumped(&[&write(&old), &write(&one)]);
        restore(connection, &bytes, "REPLACE", OK);
        expect_value(connection, "one", 1);
        expect_value(connection, "old", 2);
    });
}

#[test]
fn flush_removes_the_libraries_that_are_there() {
    with_old_libraries(|connection| {
        restore(connection, TWO, "FLUSH", OK);
        expect_missing(connection, "old");
        expect_value(connection, "one", 1);
        expect_value(connection, "two", 2);
    });
}

#[test]
fn unknown_policy_is_refused() {
    with_old_libraries(|connection| {
        let error = "Wrong restore policy given, value should be either FLUSH, APPEND or REPLACE.";
        refuse(connection, TWO, "OTHER", error);
        expect_old_libraries(connection);
        restore(connection, ONE, "REPLACE", OK);
        expect_value(connection, "one", 1);
    });
}

#[test]
fn wrong_checksum_is_refused() {
    with_old_libraries(|connection| {
        for place in [0, 20, ONE.len() - 10, ONE.len() - 1] {
            let mut bytes = ONE.to_vec();
            bytes[place] ^= 1;
            refuse(connection, &bytes, "FLUSH", DAMAGED);
        }
        for length in [0, 1, 9, 10, ONE.len() - 1] {
            refuse(connection, &ONE[..length], "FLUSH", DAMAGED);
        }
        expect_old_libraries(connection);
        restore(connection, ONE, "REPLACE", OK);
        expect_value(connection, "one", 1);
    });
}

#[test]
fn only_known_versions_are_restored() {
    with_old_libraries(|connection| {
        let content = &ONE[..ONE.len() - 10];
        for version in [0, 12, 79, 82] {
            let bytes = with_version(content, version);
            refuse(connection, &bytes, "FLUSH", DAMAGED);
        }
        expect_old_libraries(connection);
        for version in [1, 11, 80, 81] {
            let bytes = with_version(content, version);
            restore(connection, &bytes, "FLUSH", OK);
            expect_value(connection, "one", 1);
        }
    });
}

#[test]
fn other_marks_are_refused() {
    with_old_libraries(|connection| {
        let (one, two) = (write(&library("one", "one", 1)), library("two", "two", 2));
        for (mark, error) in [
            (0, NO_LIBRARY),
            (0xf4, NO_LIBRARY),
            (0xf6, "Pre-GA function format not supported"),
            (0xff, NO_LIBRARY),
        ] {
            let mut other = write(&two);
            other[0] = mark;
            refuse(connection, &dumped(&[&other]), "FLUSH", error);
            refuse(connection, &dumped(&[&one, &other]), "FLUSH", error);
        }
        expect_old_libraries(connection);
    });
}

#[test]
fn cut_libraries_are_refused() {
    with_old_libraries(|connection| {
        let (one, two) = (library("one", "one", 1), library("two", "two", 2));
        let (one, two) = (write(&one), write(&two));
        for length in [1, 2, 3, 30, two.len() - 11] {
            let cut = &two[..length];
            refuse(connection, &dumped(&[cut]), "FLUSH", CUT);
            refuse(connection, &dumped(&[&one, cut]), "FLUSH", CUT);
        }
        for text in [&b"\xf5\xc4"[..], b"\xf5\xc3\x02\x05\x20\x05"] {
            refuse(connection, &dumped(&[text]), "FLUSH", CUT);
        }
        expect_old_libraries(connection);
    });
}

#[test]
fn end_of_the_bytes_counts_as_text() {
    let (_server, mut connection) = start();
    let text = write(&format!("{}\n--", library("one", "one", 1)));
    let error = "Missing library metadata";
    refuse(&mut connection, &dumped(&[b"\xf5\x0a"]), "", error);
    let mut longer = text.clone();
    longer[2] += 1;
    restore(&mut connection, &dumped(&[&longer]), "", OK);
    expect_value(&mut connection, "one", 1);
}

#[test]
fn libraries_that_do_not_load_are_refused() {
    with_old_libraries(|connection| {
        let one = write(&library("one", "one", 1));
        for (text, error) in [
            ("return 1", "Missing library metadata"),
            ("#!lua name=bad\nlocal a = 1", "No functions registered"),
            ("#!other name=bad\nreturn 1", "Engine 'other' not found"),
            (
                "#!lua name=bad\nfoo(",
                "Error compiling function: user_function:2: unexpected symbol near '<eof>'",
            ),
        ] {
            let bad = write(text);
            refuse(connection, &dumped(&[&bad]), "FLUSH", error);
            refuse(connection, &dumped(&[&one, &bad]), "FLUSH", error);
            refuse(connection, &dumped(&[&bad, b"\x01"]), "", error);
            refuse(connection, &dumped(&[&one, &bad]), "", error);
        }
        refuse(
            connection,
            &dumped(&[b"\xf5\xc0\x05"]),
            "",
            "Missing library metadata",
        );
        expect_old_libraries(connection);
    });
}

#[test]
fn names_used_twice_are_refused() {
    with_old_libraries(|connection| {
        let one = write(&library("one", "one", 1));
        let other = write(&library("other", "one", 1));
        let bad = write("#!lua name=one\nfoo(");
        let twice = "Library 'one' already exists";
        for bytes in [
            dumped(&[&one, &one]),
            dumped(&[&one, &bad]),
            dumped(&[&one, &one, b"\x01"]),
        ] {
            refuse(connection, &bytes, "REPLACE", twice);
        }
        let error = "Function one already exists";
        refuse(connection, &dumped(&[&one, &other]), "FLUSH", error);
        refuse(connection, &dumped(&[&other]), "", error);
        refuse(connection, &dumped(&[&other]), "REPLACE", error);
        let old = write(&library("another", "old", 1));
        let error = "Library one already exists";
        refuse(connection, &dumped(&[&old, &one]), "", error);
        expect_old_libraries(connection);
        restore(connection, &dumped(&[&other]), "FLUSH", OK);
        expect_value(connection, "one", 1);
    });
}
