use support::{Connection, OK, request, run, start_server};

const NAME: &str = "dump_payload_sanitizations";
const TEXT: &[u8] = b"\0\x01v\x51\0\x37\xfd\xba\x50\x7a\xf5\x04\xb3";
const LIST: &[u8] =
    b"\x12\x01\x02\x0d\x0d\0\0\0\x02\0\x81a\x02\x81b\x02\xff\x51\0\xce\x1e\x7e\x6b\x70\x8c\x35\xcc";
const NUMBERS: &[u8] =
    b"\x0b\x0e\x02\0\0\0\x03\0\0\0\x01\0\x02\0\x03\0\x51\0\x03\xf7\x28\0\x0e\xa3\xc3\x66";
const SET: &[u8] = b"\x14\x0a\x0a\0\0\0\x01\0\x81a\x02\xff\x51\0\x38\xf5\xb6\x4a\x07\xbd\x1c\x80";
const HASH: &[u8] =
    b"\x10\x0c\x0c\0\0\0\x02\0\x81a\x02\x01\x01\xff\x51\0\x22\x53\xe7\x0a\xc9\xda\x6a\xa6";
const SORTED_SET: &[u8] =
    b"\x11\x0c\x0c\0\0\0\x02\0\x81a\x02\x01\x01\xff\x51\0\x0e\xf0\xba\x5a\xb4\x64\xbd\x7f";

fn expect_count(connection: &mut Connection, wanted: usize) {
    connection.send(&request(&[b"INFO", b"stats"]));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    let text = String::from_utf8(text).unwrap();
    let line = format!("\r\n{NAME}:{wanted}\r\n");
    assert!(text.contains(&line), "{wanted}: {text}");
    let errors = text.find("\r\ntotal_error_replies:");
    assert!(errors < text.find(NAME), "{text}");
}

fn restore(connection: &mut Connection, payload: &[u8], reply: &[u8]) {
    connection.send(&request(&[b"RESTORE", b"key", b"0", payload, b"REPLACE"]));
    connection.expect_reply(reply);
}

#[test]
fn checked_parts_of_payloads_are_counted() {
    let server = start_server();
    let connection = &mut server.connect("");
    expect_count(connection, 0);
    restore(connection, TEXT, OK);
    expect_count(connection, 0);
    for (number, payload) in [LIST, NUMBERS, SET, HASH, SORTED_SET].iter().enumerate() {
        restore(connection, payload, OK);
        expect_count(connection, number + 1);
    }
    let wrong = b"-ERR DUMP payload version or checksum are wrong\r\n";
    restore(connection, &LIST[1..], wrong);
    expect_count(connection, 5);
    run(connection, "CONFIG RESETSTAT", OK);
    expect_count(connection, 0);
}
