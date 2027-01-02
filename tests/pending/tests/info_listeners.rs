use std::net::TcpListener;
use support::{Connection, OK, free_port, request, run, start_server, start_server_with};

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

fn expect_order(text: &str, names: &[&str]) {
    let fields = text.lines().filter_map(|line| line.split_once(':'));
    let fields: Vec<_> = fields.map(|(name, _)| name).collect();
    let place = |name: &&str| fields.iter().position(|field| field == name);
    let places: Vec<_> = names.iter().map(place).collect();
    assert!(places.iter().all(Option::is_some), "{places:?}: {text}");
    assert!(places.is_sorted(), "{places:?}: {text}");
}

fn listeners(connection: &mut Connection) -> Vec<String> {
    let text = ask(connection, "INFO server");
    let lines = text.lines().filter(|line| line.starts_with("listener"));
    lines.map(String::from).collect()
}

fn change(connection: &mut Connection, addresses: &[u8]) {
    connection.send(&request(&[b"CONFIG", b"SET", b"bind", addresses]));
    connection.expect_reply(OK);
}

#[test]
fn the_addresses_are_shown() {
    let server = start_server();
    let connection = &mut server.connect("");
    let port = server.port();
    let one = format!("listener0:name=tcp,bind=127.0.0.1,port={port}");
    assert_eq!(listeners(connection), [&*one]);
    let text = ask(connection, "INFO server");
    expect_order(&text, &["availability_zone", "listener0"]);
    change(connection, b"127.0.0.1 127.0.0.2");
    let two = format!("listener0:name=tcp,bind=127.0.0.1,bind=127.0.0.2,port={port}");
    assert_eq!(listeners(connection), [&*two]);
    change(connection, b"127.0.0.1 -::1");
    let both = format!("listener0:name=tcp,bind=127.0.0.1,bind=-::1,port={port}");
    let has_both = TcpListener::bind("[::1]:0").is_ok();
    assert_eq!(
        listeners(connection),
        [&*[one.clone(), both][usize::from(has_both)]]
    );
    run(connection, "CONFIG SET bind 127.0.0.1", OK);
    assert_eq!(listeners(connection), [&*one]);
}

#[test]
fn the_unix_socket_is_shown() {
    let name = format!("hotkeep-listeners-{}", free_port().unwrap());
    let path = std::env::temp_dir().join(name);
    let path = path.to_str().unwrap();
    let server = start_server_with(&["--unixsocket", path], &[]);
    let connection = &mut server.connect("");
    let first = format!("listener0:name=tcp,bind=127.0.0.1,port={}", server.port());
    let second = format!("listener1:name=unix,bind={path}");
    assert_eq!(listeners(connection), [first, second]);
}
