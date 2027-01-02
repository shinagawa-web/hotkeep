use std::time::Duration;
use support::{Connection, OK, array, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(5);
const COUNT: usize = 100;
const ITEM: &str = "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
const TIMES: usize = 100;
const CLOSED: &str = "client_output_buffer_limit_disconnections:";

fn expect_closed(connection: &mut Connection, count: usize) {
    connection.send(&request(&[b"INFO", b"stats"]));
    let mut text = String::new();
    while !text.ends_with("\r\n") {
        text.push(connection.receive_exactly(1)[0].into());
    }
    let length = text.trim_end().strip_prefix('$').unwrap().parse().unwrap();
    let text = String::from_utf8(connection.receive_exactly(length)).unwrap();
    connection.expect_reply(b"\r\n");
    assert!(text.contains(&format!("{CLOSED}{count}\r\n")), "{text}");
}

#[test]
fn a_client_that_reads_at_once_has_the_same_limit() {
    let server = start_server();
    let asker = &mut server.connect("asker: ");
    asker.send(&request(&[
        b"CONFIG",
        b"SET",
        b"client-output-buffer-limit",
        b"normal 100kb 0 0",
    ]));
    asker.expect_reply(OK);
    let item = ITEM.repeat(TIMES);
    let mut words = vec![&b"RPUSH"[..], b"list"];
    words.extend([item.as_bytes(); COUNT]);
    asker.send(&request(&words));
    asker.expect_reply(format!(":{COUNT}\r\n").as_bytes());
    for count in 1..=5 {
        let client = &mut server.connect("client: ");
        client.read_ahead();
        client.send(&request(&[b"LRANGE", b"list", b"0", b"-1"]));
        let (received, is_closed) = client.receive_for(LIMIT);
        assert!(is_closed, "still open after {} bytes", received.len());
        expect_closed(asker, count);
    }
    let client = &mut server.connect("client: ");
    for _ in 0..5 {
        client.send(&request(&[b"LRANGE", b"list", b"0", b"15"]));
        client.expect_reply(&array(&[&item; 16]));
    }
    expect_closed(asker, 5);
}

#[test]
fn a_short_reply_is_not_counted() {
    let server = start_server();
    let client = &mut server.connect("");
    client.send(&request(&[
        b"CONFIG",
        b"SET",
        b"client-output-buffer-limit",
        b"normal 1kb 0 0",
    ]));
    client.expect_reply(OK);
    let item = ITEM.repeat(TIMES);
    run(client, &format!("RPUSH list {item} {item}"), b":2\r\n");
    run(client, "LRANGE list 0 -1", &array(&[&item, &item]));
    expect_closed(client, 0);
}
