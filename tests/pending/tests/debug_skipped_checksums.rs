use support::{Connection, OK, OwnServer, bulk, exchange, request, run, start_server_with};

const DAMAGED: &[u8] = b"-ERR DUMP payload version or checksum are wrong\r\n";
const BAD_DATA: &[u8] = b"-ERR Bad data format\r\n";
const TEXT: &[u8] = b"\x00\x01v\x0b\x00\x00\x00\x00\x00\x00\x00\x00\x00";
const TEXT_OF_ANOTHER_VERSION: &[u8] = b"\x00\x01v\xff\xff\x00\x00\x00\x00\x00\x00\x00\x00";
const LONG_LENGTH: &[u8] = b"\x09\x18\x02\xfe\x03\x00\x00\x00abc\x03\x00def\
    \x03ghi\x03\x00jkl\xff\x50\x00\x00\x00\x00\x00\x00\x00\x00\x00";
const CODE: &[u8] = b"#!lua name=l\nredis.register_function('f', function() return 1 end)";

fn start() -> (OwnServer, Connection) {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let connection = server.connect("");
    (server, connection)
}

fn skip(connection: &mut Connection, word: &str) {
    let line = format!("DEBUG SET-SKIP-CHECKSUM-VALIDATION {word}");
    run(connection, &line, OK);
}

fn restore(connection: &mut Connection, key: &[u8], bytes: &[u8], reply: &[u8]) {
    exchange(connection, &request(&[b"RESTORE", key, b"0", bytes]), reply);
}

fn receive_bulk(connection: &mut Connection) -> Vec<u8> {
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&length[1..length.len() - 2]).unwrap();
    let length: usize = length.parse().unwrap();
    let mut bytes = connection.receive_exactly(length + 2);
    bytes.truncate(length);
    bytes
}

fn dump_with_a_wrong_sum(connection: &mut Connection, command: &[&[u8]]) -> Vec<u8> {
    connection.send(&request(command));
    let mut bytes = receive_bulk(connection);
    *bytes.last_mut().unwrap() ^= 1;
    bytes
}

#[test]
fn a_wrong_sum_is_taken_only_while_it_is_skipped() {
    let (_server, mut connection) = start();
    restore(&mut connection, b"before", TEXT, DAMAGED);
    skip(&mut connection, "1");
    restore(&mut connection, b"while", TEXT, OK);
    run(&mut connection, "GET while", b"$1\r\nv\r\n");
    skip(&mut connection, "0");
    restore(&mut connection, b"after", TEXT, DAMAGED);
    run(&mut connection, "EXISTS before after", b":0\r\n");
}

#[test]
fn the_version_is_still_checked() {
    let (_server, mut connection) = start();
    skip(&mut connection, "1");
    restore(&mut connection, b"key", TEXT_OF_ANOTHER_VERSION, DAMAGED);
    restore(&mut connection, b"key", b"abc", DAMAGED);
}

#[test]
fn a_length_in_too_many_bytes_is_refused() {
    let (_server, mut connection) = start();
    skip(&mut connection, "1");
    restore(&mut connection, b"key", LONG_LENGTH, BAD_DATA);
}

#[test]
fn the_dump_of_this_server_is_taken_with_a_wrong_sum() {
    let (_server, mut connection) = start();
    run(&mut connection, "SET text value", OK);
    let dumped = dump_with_a_wrong_sum(&mut connection, &[b"DUMP", b"text"]);
    restore(&mut connection, b"copy", &dumped, DAMAGED);
    skip(&mut connection, "1");
    restore(&mut connection, b"copy", &dumped, OK);
    run(&mut connection, "GET copy", b"$5\r\nvalue\r\n");
}

#[test]
fn a_dump_that_ends_too_early_is_refused() {
    let (_server, mut connection) = start();
    skip(&mut connection, "1");
    let bytes = [&b"\x01\x05\x0b\x00"[..], &[0; 8]].concat();
    restore(&mut connection, b"key", &bytes, BAD_DATA);
}

#[test]
fn functions_are_restored_with_a_wrong_sum() {
    let (_server, mut connection) = start();
    let load = request(&[b"FUNCTION", b"LOAD", CODE]);
    exchange(&mut connection, &load, &bulk(b"l"));
    let dumped = dump_with_a_wrong_sum(&mut connection, &[b"FUNCTION", b"DUMP"]);
    let restore = request(&[b"FUNCTION", b"RESTORE", &dumped, b"FLUSH"]);
    exchange(&mut connection, &restore, DAMAGED);
    skip(&mut connection, "1");
    exchange(&mut connection, &restore, OK);
    run(&mut connection, "FCALL f 0", b":1\r\n");
}
