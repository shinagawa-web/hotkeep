use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, on_connections, request, run, set};

const LIMIT: Duration = Duration::from_secs(20);
const LONG: usize = 50_000;
const COUNT: usize = 400;
const SMALL: usize = 1024;

fn read_text(connection: &mut Connection, words: &[&[u8]]) -> String {
    connection.send(&request(words));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn field<'a>(line: &'a str, name: &str) -> &'a str {
    let mut fields = line.trim_end().split(' ');
    let value = fields.find_map(|field| field.strip_prefix(name)?.strip_prefix('='));
    value.unwrap_or_else(|| panic!("no {name}= in {line:?}"))
}

fn size(line: &str, name: &str) -> usize {
    field(line, name).parse().unwrap()
}

fn wait_for(asker: &mut Connection, id: &str, is_wanted: impl Fn(&str) -> bool) -> String {
    let deadline = Instant::now() + LIMIT;
    loop {
        let line = read_text(asker, &[b"CLIENT", b"LIST", b"ID", id.as_bytes()]);
        if is_wanted(&line) {
            return line;
        }
        assert!(Instant::now() < deadline, "{line}");
        sleep(Duration::from_millis(10));
    }
}

fn with_other(exchanges: impl FnOnce(&mut Connection, &mut Connection, &str)) {
    on_connections(2, |connections| {
        let [asker, other] = connections else {
            unreachable!()
        };
        let line = read_text(other, &[b"CLIENT", b"INFO"]);
        exchanges(asker, other, field(&line, "id"));
    });
}

#[test]
fn room_for_the_rest_of_a_long_value() {
    with_other(|asker, other, id| {
        let value = vec![b'x'; LONG * 20];
        let whole = request(&[b"SET", b"client_buffers:long", &value]);
        let (start, rest) = whole.split_at(whole.len() - value.len());
        other.send(start);
        let line = wait_for(asker, id, |line| {
            size(line, "qbuf") > 0 && size(line, "qbuf-free") > 0
        });
        let room = size(&line, "qbuf") + size(&line, "qbuf-free");
        assert!(size(&line, "tot-mem") > room, "{line}");
        other.send(rest);
        other.expect_reply(OK);
        wait_for(asker, id, |line| {
            size(line, "qbuf") == 0 && size(line, "qbuf-free") < SMALL
        });
    });
}

#[test]
fn replies_that_do_not_fit_in_the_buffer() {
    with_other(|asker, other, id| {
        set(asker, b"client_buffers:unread", &vec![b'x'; LONG]);
        let one = request(&[b"GET", b"client_buffers:unread"]);
        other.send(&one.repeat(COUNT));
        let line = wait_for(asker, id, |line| size(line, "omem") > 0);
        assert!(size(&line, "obl") <= size(&line, "rbs"), "{line}");
        let shown = size(&line, "omem") + size(&line, "rbs");
        assert!(size(&line, "tot-mem") > shown, "{line}");
        other.receive_exactly(COUNT * (LONG + "$50000\r\n\r\n".len()));
        wait_for(asker, id, |line| {
            size(line, "omem") + size(line, "obl") == 0 && field(line, "events") == "r"
        });
    });
}

#[test]
fn messages_that_are_not_read() {
    with_other(|asker, other, id| {
        let channel = b"client_buffers:channel";
        other.send(&request(&[b"SUBSCRIBE", channel]));
        other.receive_exactly("*3\r\n$9\r\nsubscribe\r\n$22\r\n\r\n:1\r\n".len() + channel.len());
        let message = request(&[b"message", channel, &vec![b'x'; LONG]]);
        for _ in 0..COUNT {
            asker.send(&request(&[b"PUBLISH", channel, &vec![b'x'; LONG]]));
            asker.expect_reply(b":1\r\n");
        }
        let line = wait_for(asker, id, |line| size(line, "oll") > 0);
        assert!(size(&line, "omem") > 0, "{line}");
        other.receive_exactly(COUNT * message.len());
        wait_for(asker, id, |line| {
            size(line, "oll") + size(line, "omem") == 0
        });
    });
}

#[test]
fn most_bytes_of_replies_of_late() {
    with_other(|asker, other, id| {
        wait_for(asker, id, |line| size(line, "rbp") == 0);
        run(other, "SET client_buffers:peak value", OK);
        wait_for(asker, id, |line| size(line, "rbp") == OK.len());
        wait_for(asker, id, |line| size(line, "rbp") == 0);
    });
}
