use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream, UdpSocket};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, array, free_port, request, run, start_cluster, start_server, start_server_with,
};

const LOOPBACK: &str = "127.0.0.1";
const OTHER_LOOPBACK: &str = "127.0.0.2";
const OF_ANOTHER_MACHINE: &str = "203.0.113.7";
const PONG: &[u8] = b"+PONG\r\n";
const NO_PORT: &str = "Unable to listen on this port. Check server logs.";
const NO_ADDRESS: &str = "Failed to bind to specified addresses.";
const NO_NUMBER: &str = "argument couldn't be parsed into an integer";
const OUT_OF_RANGE: &str = "argument must be between 0 and 65535 inclusive";
const IMMUTABLE: &str = "can't set immutable config";

fn set(connection: &mut Connection, words: &[&str]) -> String {
    let words: Vec<_> = ["CONFIG", "SET"].iter().chain(words).collect();
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    connection.send(&request(&words));
    let mut reply = String::new();
    while !reply.ends_with("\r\n") {
        reply.push(connection.receive_exactly(1)[0].into());
    }
    reply
}

fn change(connection: &mut Connection, words: &[&str]) {
    assert_eq!(set(connection, words), "+OK\r\n", "{words:?}");
}

/// A server that another test starts at this moment holds the port that was tried for a while.
fn take_port(connection: &mut Connection, port: u16) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let words = ["port", &port.to_string()];
    while set(connection, &words).ends_with(&format!("{NO_PORT}\r\n")) {
        assert!(Instant::now() < deadline, "the port {port} stays taken");
        sleep(Duration::from_millis(5));
    }
}

fn refuse(connection: &mut Connection, words: &[&str], name: &str, reason: &str) {
    let start = "-ERR CONFIG SET failed (possibly related to argument";
    let wanted = format!("{start} '{name}') - {reason}\r\n");
    assert_eq!(set(connection, words), wanted, "{words:?}");
}

fn expect(connection: &mut Connection, name: &str, value: &str) {
    let wanted = array(&[name, value]);
    run(connection, &format!("CONFIG GET {name}"), &wanted);
}

fn reach(address: &str, port: u16) -> std::io::Result<TcpStream> {
    let address: IpAddr = address.parse().unwrap();
    let stream = TcpStream::connect((address, port))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    Ok(stream)
}

fn ping(mut stream: &TcpStream) {
    stream.write_all(b"PING\r\n").unwrap();
    let mut reply = [0; PONG.len()];
    stream.read_exact(&mut reply).unwrap();
    assert_eq!(reply, PONG);
}

fn check_answers(address: &str, port: u16) {
    ping(&reach(address, port).unwrap());
}

fn check_closed(address: &str, port: u16) {
    let error = reach(address, port).err().map(|error| error.kind());
    let closed = Some(ErrorKind::ConnectionRefused);
    assert_eq!(error, closed, "{address} {port}");
}

fn outside_address() -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
    socket.connect("192.0.2.1:9").ok()?;
    let address = socket.local_addr().ok()?.ip();
    let is_outside = !address.is_loopback() && !address.is_unspecified();
    is_outside.then(|| address.to_string())
}

#[test]
fn a_new_port() {
    let server = start_server();
    let mut connection = server.connect("port: ");
    let old = server.port();
    expect(&mut connection, "port", &old.to_string());
    let before: Vec<_> = (0..32).map(|_| reach(LOOPBACK, old).unwrap()).collect();
    before.iter().for_each(ping);
    let new = free_port().unwrap();
    take_port(&mut connection, new);
    check_closed(LOOPBACK, old);
    let after: Vec<_> = (0..64).map(|_| reach(LOOPBACK, new).unwrap()).collect();
    before.iter().chain(&after).for_each(ping);
    expect(&mut connection, "port", &new.to_string());
    change(&mut connection, &["port", &new.to_string()]);
    change(&mut connection, &["Port", &old.to_string()]);
    check_closed(LOOPBACK, new);
    check_answers(LOOPBACK, old);
    after.iter().for_each(ping);
}

#[test]
fn a_change_in_a_transaction() {
    let server = start_server();
    let mut connection = server.connect("transaction: ");
    let new = free_port().unwrap();
    run(&mut connection, "MULTI", OK);
    run(
        &mut connection,
        &format!("CONFIG SET port {new}"),
        b"+QUEUED\r\n",
    );
    run(&mut connection, "PING", b"+QUEUED\r\n");
    run(&mut connection, "EXEC", b"*2\r\n+OK\r\n+PONG\r\n");
    check_closed(LOOPBACK, server.port());
    check_answers(LOOPBACK, new);
}

#[test]
fn a_port_that_is_taken_changes_nothing() {
    let server = start_server();
    let mut connection = server.connect("taken: ");
    let other = TcpListener::bind((LOOPBACK, 0)).unwrap();
    let taken = &other.local_addr().unwrap().port().to_string();
    let free = &free_port().unwrap().to_string();
    let with_memory = ["maxmemory", "100mb", "port", taken, "maxclients", "50"];
    refuse(&mut connection, &["port", taken], "port", NO_PORT);
    refuse(&mut connection, &with_memory, "port", NO_PORT);
    let both = ["port", taken, "bind", LOOPBACK];
    refuse(&mut connection, &both, "port", NO_PORT);
    let both = ["bind", LOOPBACK, "port", taken];
    refuse(&mut connection, &both, "bind", NO_ADDRESS);
    let wrong = ["port", free, "maxmemory", "x"];
    let reason = "argument must be a memory value";
    refuse(&mut connection, &wrong, "maxmemory", reason);
    for wrong in ["", "x", "1x", " 1", "07001"] {
        refuse(&mut connection, &["port", wrong], "port", NO_NUMBER);
    }
    for wrong in ["-1", "65536"] {
        refuse(&mut connection, &["port", wrong], "port", OUT_OF_RANGE);
    }
    let twice = ["port", free, "port", free];
    refuse(&mut connection, &twice, "port", "duplicate parameter");
    expect(&mut connection, "maxmemory", "0");
    expect(&mut connection, "port", &server.port().to_string());
    expect(&mut connection, "bind", LOOPBACK);
    check_answers(LOOPBACK, server.port());
    check_closed(LOOPBACK, free.parse().unwrap());
}

#[test]
fn new_addresses() {
    let server = start_server();
    let port = server.port();
    let mut connection = server.connect("addresses: ");
    expect(&mut connection, "bind", LOOPBACK);
    change(&mut connection, &["bind", "127.0.0.2 127.0.0.1"]);
    expect(&mut connection, "bind", "127.0.0.2 127.0.0.1");
    check_answers(LOOPBACK, port);
    check_answers(OTHER_LOOPBACK, port);
    change(&mut connection, &["bind", OTHER_LOOPBACK]);
    check_closed(LOOPBACK, port);
    check_answers(OTHER_LOOPBACK, port);
    run(&mut connection, "PING", PONG);
    let new = free_port().unwrap();
    let both = ["bind", "127.0.0.1 127.0.0.3", "port", &new.to_string()];
    change(&mut connection, &both);
    check_closed(OTHER_LOOPBACK, port);
    check_answers(LOOPBACK, new);
    check_answers("127.0.0.3", new);
    change(&mut connection, &["bind", LOOPBACK]);
    check_closed("127.0.0.3", new);
    check_answers(LOOPBACK, new);
}

#[test]
fn an_address_that_is_not_there_changes_nothing() {
    let server = start_server();
    let mut connection = server.connect("no address: ");
    let with_another = format!("127.0.0.2 {OF_ANOTHER_MACHINE}");
    for wrong in [
        OF_ANOTHER_MACHINE,
        &with_another,
        "no-address",
        "127.0.0.1 127.0.0.1",
        "127.0.0.2 127.0.0.2",
    ] {
        let words = ["requirepass", "secret", "maxmemory", "100mb", "bind", wrong];
        refuse(&mut connection, &words, "bind", NO_ADDRESS);
        expect(&mut connection, "bind", LOOPBACK);
        check_answers(LOOPBACK, server.port());
        check_closed(OTHER_LOOPBACK, server.port());
    }
    expect(&mut connection, "maxmemory", "0");
    run(
        &mut connection,
        "CONFIG SET bind 127.0.0.1 127.0.0.2",
        b"-ERR syntax error\r\n",
    );
}

#[test]
fn every_address_with_a_password() {
    let server = start_server();
    let port = server.port();
    let mut connection = server.connect("every address: ");
    let every = ["requirepass", "secret", "bind", "0.0.0.0"];
    change(&mut connection, &every);
    expect(&mut connection, "bind", "0.0.0.0");
    drop(reach("127.0.0.3", port).unwrap());
    let wrong = format!("127.0.0.1 {OF_ANOTHER_MACHINE}");
    refuse(&mut connection, &["bind", &wrong], "bind", NO_ADDRESS);
    drop(reach("127.0.0.3", port).unwrap());
    expect(&mut connection, "bind", "0.0.0.0");
    change(&mut connection, &["bind", LOOPBACK]);
    check_closed("127.0.0.3", port);
    change(&mut connection, &["bind", "0.0.0.0"]);
    drop(reach("127.0.0.3", port).unwrap());
    change(&mut connection, &["bind", LOOPBACK, "requirepass", ""]);
    check_answers(LOOPBACK, port);
}

#[test]
fn without_a_password_no_client_outside_reaches_the_data() {
    let outside = outside_address();
    for first in [
        &["bind", "0.0.0.0"][..],
        &["bind", "0.0.0.0", "requirepass", ""],
    ] {
        let server = start_server();
        let mut connection = server.connect("outside: ");
        let reply = set(&mut connection, first);
        let is_taken = reply == "+OK\r\n";
        expect(
            &mut connection,
            "bind",
            [LOOPBACK, "0.0.0.0"][usize::from(is_taken)],
        );
        check_answers(LOOPBACK, server.port());
        let stream = outside
            .as_ref()
            .map(|address| reach(address, server.port()));
        if let Some(Ok(mut stream)) = stream {
            let _ = stream.write_all(b"GET key\r\n");
            let mut reply = Vec::new();
            let _ = stream.read_to_end(&mut reply);
            let refused = reply.is_empty() || reply.starts_with(b"-DENIED ");
            assert!(refused, "\"{}\"", reply.escape_ascii());
        }
    }
}

#[test]
fn no_port_and_no_address() {
    for words in [["port", "0"], ["bind", ""]] {
        let server = start_server();
        let mut connection = server.connect("nothing: ");
        if set(&mut connection, &words) != "+OK\r\n" {
            check_answers(LOOPBACK, server.port());
        }
        let both = ["port", &server.port().to_string(), "bind", LOOPBACK];
        change(&mut connection, &both);
        check_answers(LOOPBACK, server.port());
    }
}

#[test]
fn the_file_gets_them() {
    let path = std::env::temp_dir().join(format!("port-{}.conf", free_port().unwrap()));
    std::fs::write(&path, "# first\nport 1\n# last\n").unwrap();
    let server = start_server_with(&[path.to_str().unwrap()], &[]);
    let mut connection = server.connect("file: ");
    let read = |connection: &mut Connection| {
        run(connection, "CONFIG REWRITE", OK);
        let text = std::fs::read_to_string(&path).unwrap();
        let names = ["port ", "bind ", "replicaof "];
        let lines = text.lines();
        let found = lines.filter(|line| names.iter().any(|name| line.starts_with(name)));
        let mut found: Vec<_> = found.map(String::from).collect();
        found.sort();
        found
    };
    let (new, nobody) = (free_port().unwrap(), free_port().unwrap());
    let both = ["port", &new.to_string(), "bind", "127.0.0.1 127.0.0.2"];
    change(&mut connection, &both);
    let wanted = ["bind 127.0.0.1 127.0.0.2".into(), format!("port {new}")];
    assert_eq!(read(&mut connection), wanted);
    expect(&mut connection, "replicaof", "");
    run(
        &mut connection,
        &format!("REPLICAOF 127.0.0.1 {nobody}"),
        OK,
    );
    let primary = format!("127.0.0.1 {nobody}");
    expect(&mut connection, "replicaof", &primary);
    expect(&mut connection, "slaveof", &primary);
    let followed = format!("replicaof \"127.0.0.1\" {nobody}");
    assert_eq!(read(&mut connection)[2..], [followed]);
    run(&mut connection, "REPLICAOF NO ONE", OK);
    assert_eq!(read(&mut connection), wanted);
    std::fs::remove_file(&path).unwrap();
    for name in ["replicaof", "slaveof"] {
        refuse(&mut connection, &[name, &primary], name, IMMUTABLE);
    }
}

#[test]
fn what_the_settings_are() {
    let mut connection = support::connect("information: ");
    let fields = |fields: &[&[u8]]| [b"*1\r\n", &*fields.concat()].concat();
    let text = |text: &str| support::bulk(text.as_bytes());
    let (name, kind, flags) = (text("name"), text("type"), text("flags"));
    let special = text("special");
    let bind = [text("bind"), kind.clone(), special.clone(), flags.clone()].concat();
    let wanted = fields(&[b"*6\r\n", &name, &bind, &array(&["multi-arg"])]);
    run(&mut connection, "CONFIG INFO bind", &wanted);
    let port = [text("port"), kind.clone(), text("numeric"), flags.clone()].concat();
    let range = [text("range"), array(&["0", "65535"])].concat();
    let wanted = fields(&[b"*8\r\n", &name, &port, b"*0\r\n", &range]);
    run(&mut connection, "CONFIG INFO port", &wanted);
    for (shown, other, known) in [
        ("replicaof", "slaveof", &["immutable", "multi-arg"][..]),
        ("slaveof", "replicaof", &["immutable", "multi-arg", "alias"]),
    ] {
        let start = [text(shown), kind.clone(), special.clone(), flags.clone()].concat();
        let end = [array(known), text("alias"), text(other)].concat();
        let wanted = fields(&[b"*8\r\n", &name, &start, &end]);
        run(&mut connection, &format!("CONFIG INFO {shown}"), &wanted);
    }
}

#[test]
fn in_a_cluster() {
    let servers = start_cluster(1);
    let mut connection = servers[0].connect("cluster: ");
    let old = servers[0].port();
    change(&mut connection, &["port", &old.to_string()]);
    change(&mut connection, &["bind", "127.0.0.1 127.0.0.2"]);
    check_answers(OTHER_LOOPBACK, old);
    let new = free_port().unwrap();
    let is_taken = set(&mut connection, &["port", &new.to_string()]) == "+OK\r\n";
    let (open, closed) = [(old, new), (new, old)][usize::from(is_taken)];
    check_answers(LOOPBACK, open);
    check_closed(LOOPBACK, closed);
    expect(&mut connection, "port", &open.to_string());
}
