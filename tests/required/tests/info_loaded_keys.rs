use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, request, run, start_server};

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

const NAMES: [&str; 2] = ["rdb_last_load_keys_expired", "rdb_last_load_keys_loaded"];

fn loaded(connection: &mut Connection) -> [String; 2] {
    let text = ask(connection, "INFO persistence");
    expect_order(&text, &["rdb_saves", NAMES[0], NAMES[1], "aof_enabled"]);
    NAMES.map(|name| find(&text, name).into())
}

#[test]
fn the_keys_of_the_last_load_are_counted() {
    let server = start_server();
    let connection = &mut server.connect("");
    assert_eq!(loaded(connection), ["0", "0"]);
    for line in [
        "SET first 1",
        "SET second 2 EX 1000",
        "SET short 3 PX 400",
        "SELECT 3",
        "SET third 4",
        "SAVE",
    ] {
        run(connection, line, OK);
    }
    assert_eq!(loaded(connection), ["0", "0"]);
    sleep(Duration::from_millis(450));
    server.start_again();
    let connection = &mut server.connect("");
    assert_eq!(loaded(connection), ["1", "3"]);
    run(connection, "DBSIZE", b":2\r\n");
    run(connection, "FLUSHALL", OK);
    run(connection, "CONFIG RESETSTAT", OK);
    assert_eq!(loaded(connection), ["1", "3"]);
}
