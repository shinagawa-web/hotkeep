use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn find<'a>(text: &'a str, name: &str) -> &'a str {
    let mut fields = text.lines().filter_map(|line| line.split_once(':'));
    let found = fields.find(|(field, _)| *field == name);
    found.unwrap_or_else(|| panic!("no {name} in {text}")).1
}

fn expect_order(text: &str, names: &[&str]) {
    let fields = text.lines().filter_map(|line| line.split_once(':'));
    let fields: Vec<_> = fields.map(|(name, _)| name).collect();
    let place = |name: &&str| fields.iter().position(|field| field == name);
    let places: Vec<_> = names.iter().map(place).collect();
    assert!(places.iter().all(Option::is_some), "{places:?}: {text}");
    assert!(places.is_sorted(), "{places:?}: {text}");
}

fn wait_for(connection: &mut Connection, line: &str, is_there: impl Fn(&str) -> bool) -> String {
    let deadline = Instant::now() + LIMIT;
    loop {
        let text = ask(connection, line);
        if is_there(&text) {
            return text;
        }
        assert!(Instant::now() < deadline, "{text}");
        sleep(PAUSE);
    }
}

const INPUT: &str = "client_recent_max_input_buffer";
const OUTPUT: &str = "client_recent_max_output_buffer";
const SIZE: usize = 1_000_000;

fn size(text: &str, name: &str) -> usize {
    find(text, name).parse().unwrap()
}

#[test]
fn a_request_that_is_not_whole_is_shown_and_forgotten() {
    let server = start_server();
    let connection = &mut server.connect("");
    let text = ask(connection, "INFO clients");
    expect_order(&text, &["maxclients", INPUT, OUTPUT, "blocked_clients"]);
    assert!(size(&text, INPUT) < SIZE / 2 && size(&text, OUTPUT) < SIZE / 2);
    let mut other = server.connect("other: ");
    let value = vec![b'x'; SIZE];
    let whole = request(&[b"SET", b"key", &value]);
    let (first, last) = whole.split_at(SIZE * 3 / 4);
    other.send(first);
    wait_for(connection, "INFO clients", |text| {
        size(text, INPUT) > SIZE / 2
    });
    other.send(last);
    other.expect_reply(OK);
    assert!(size(&ask(connection, "INFO clients"), INPUT) > SIZE / 2);
    wait_for(connection, "INFO clients", |text| {
        size(text, INPUT) < SIZE / 2
    });
}

#[test]
fn messages_that_nobody_reads_are_shown() {
    const COUNT: usize = 20;
    let server = start_server();
    let connection = &mut server.connect("");
    let mut other = server.connect("other: ");
    run(
        &mut other,
        "SUBSCRIBE channel",
        b"*3\r\n$9\r\nsubscribe\r\n$7\r\nchannel\r\n:1\r\n",
    );
    let message = vec![b'x'; SIZE];
    for _ in 0..COUNT {
        connection.send(&request(&[b"PUBLISH", b"channel", &message]));
        connection.expect_reply(b":1\r\n");
    }
    let text = wait_for(connection, "INFO clients", |text| {
        size(text, OUTPUT) > SIZE / 2
    });
    assert!(size(&text, OUTPUT) < 2 * COUNT * SIZE, "{text}");
}
