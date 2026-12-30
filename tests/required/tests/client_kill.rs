use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, OwnServer, bulk, exchange, on_connection, request, run, start_server,
};

const LIMIT: Duration = Duration::from_secs(10);
const QUEUED: &[u8] = b"+QUEUED\r\n";
const NONE: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const TWO: &[u8] = b":2\r\n";
const SYNTAX: &str = "syntax error";
const NO_CLIENT: &str = "No such client";

fn read_text(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut start = Vec::new();
    while !start.ends_with(b"\r\n") {
        start.extend(connection.receive_exactly(1));
    }
    let start = String::from_utf8(start).unwrap();
    let length = start.strip_prefix(['$', '=']).map(str::trim_end);
    let length = length.unwrap_or_else(|| panic!("{line} was answered {start:?}"));
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn field<'a>(line: &'a str, name: &str) -> &'a str {
    let mut fields = line.trim_end().split(' ');
    let value = fields.find_map(|field| field.strip_prefix(name)?.strip_prefix('='));
    value.unwrap_or_else(|| panic!("no {name}= in {line:?}"))
}

fn id(connection: &mut Connection) -> u64 {
    let line = read_text(connection, "CLIENT INFO");
    field(&line, "id").parse().unwrap()
}

fn listed(asker: &mut Connection, filters: &str) -> Vec<u64> {
    let list = read_text(asker, &format!("CLIENT LIST {filters}"));
    list.lines()
        .map(|line| field(line, "id").parse().unwrap())
        .collect()
}

fn wait_for_a_second(asker: &mut Connection, id: u64, name: &str) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let line = read_text(asker, &format!("CLIENT LIST ID {id}"));
        if field(&line, name) != "0" {
            return;
        }
        assert!(Instant::now() < deadline, "{line}");
        sleep(Duration::from_millis(50));
    }
}

fn hello_3(connection: &mut Connection) {
    connection.send(&[request(&[b"HELLO", b"3"]), request(&[b"PING"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(b"+PONG\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
}

fn subscribed(kind: &str, channel: &str, count: usize) -> Vec<u8> {
    let (kind_length, length) = (kind.len(), channel.len());
    format!("*3\r\n${kind_length}\r\n{kind}\r\n${length}\r\n{channel}\r\n:{count}\r\n").into()
}

fn start(count: usize) -> (OwnServer, Vec<Connection>, Vec<u64>) {
    let server = start_server();
    let clients = (0..count).map(|number| {
        let mut connection = server.connect(&format!("connection {number}: "));
        let id = id(&mut connection);
        (connection, id)
    });
    let (connections, ids) = clients.unzip();
    (server, connections, ids)
}

fn address(connection: &mut Connection) -> String {
    field(&read_text(connection, "CLIENT INFO"), "addr").into()
}

fn address_in_list(asker: &mut Connection, id: u64) -> String {
    let line = read_text(asker, &format!("CLIENT LIST ID {id}"));
    field(&line, "addr").into()
}

fn expect_end(connection: &mut Connection, last: &[u8]) {
    let (received, closed) = connection.receive_for(LIMIT);
    let received = received.escape_ascii().to_string();
    assert_eq!(received, last.escape_ascii().to_string());
    assert!(closed, "the connection is still open");
}

fn all(asker: &mut Connection) -> Vec<u64> {
    listed(asker, "TYPE normal")
}

fn wait_until_blocked(asker: &mut Connection, id: u64) {
    let deadline = Instant::now() + LIMIT;
    while field(&read_text(asker, &format!("CLIENT LIST ID {id}")), "flags") != "b" {
        assert!(Instant::now() < deadline, "the client does not wait");
        sleep(Duration::from_millis(10));
    }
}

fn check_errors(cases: &[(&str, &str)]) {
    on_connection(|connection| {
        for (arguments, error) in cases {
            let error = format!("-ERR {error}\r\n");
            run(
                connection,
                &format!("CLIENT KILL {arguments}"),
                error.as_bytes(),
            );
        }
    });
}

#[test]
fn an_address() {
    let (_server, mut connections, ids) = start(3);
    let [asker, other, _] = &mut connections[..] else {
        unreachable!()
    };
    let address = address(other);
    run(asker, &format!("CLIENT KILL {address}"), OK);
    assert_eq!(all(asker), [ids[0], ids[2]]);
    expect_end(other, b"");
    let error = format!("-ERR {NO_CLIENT}\r\n");
    run(asker, &format!("CLIENT KILL {address}"), error.as_bytes());
}

#[test]
fn one_argument_that_is_no_address() {
    check_errors(&[
        ("nope", NO_CLIENT),
        ("127.0.0.1:1", NO_CLIENT),
        ("ID", NO_CLIENT),
        ("TYPE", NO_CLIENT),
        ("", NO_CLIENT),
    ]);
}

#[test]
fn ids() {
    let (_server, mut connections, ids) = start(5);
    let (asker, others) = connections.split_first_mut().unwrap();
    run(asker, &format!("CLIENT KILL ID {}", ids[1]), ONE);
    expect_end(&mut others[0], b"");
    assert_eq!(all(asker), [ids[0], ids[2], ids[3], ids[4]]);
    run(asker, &format!("CLIENT KILL ID {}", ids[1]), NONE);
    run(
        asker,
        &format!("client kill id {} 999999 {}", ids[2], ids[3]),
        TWO,
    );
    expect_end(&mut others[1], b"");
    expect_end(&mut others[2], b"");
    assert_eq!(all(asker), [ids[0], ids[4]]);
    run(&mut others[3], "PING", b"+PONG\r\n");
}

#[test]
fn types() {
    let (_server, mut connections, ids) = start(4);
    let [asker, plain, subscriber, resp3] = &mut connections[..] else {
        unreachable!()
    };
    run(subscriber, "SUBSCRIBE c", &subscribed("subscribe", "c", 1));
    hello_3(resp3);
    run(
        resp3,
        "SUBSCRIBE c",
        b">3\r\n$9\r\nsubscribe\r\n$1\r\nc\r\n:1\r\n",
    );
    for name in ["master", "primary", "slave", "replica"] {
        run(asker, &format!("CLIENT KILL TYPE {name}"), NONE);
    }
    run(asker, "CLIENT KILL TYPE pubsub", TWO);
    expect_end(subscriber, b"");
    expect_end(resp3, b"");
    assert_eq!(all(asker), [ids[0], ids[1]]);
    run(asker, "CLIENT KILL TYPE NORMAL", ONE);
    expect_end(plain, b"");
    assert_eq!(all(asker), [ids[0]]);
}

#[test]
fn addr_and_laddr() {
    let (server, mut connections, ids) = start(4);
    let [asker, second, third, fourth] = &mut connections[..] else {
        unreachable!()
    };
    run(asker, "CLIENT KILL ADDR nope", NONE);
    run(asker, "CLIENT KILL LADDR nope", NONE);
    let address = address(second);
    run(asker, &format!("CLIENT KILL LADDR {address}"), NONE);
    run(asker, &format!("CLIENT KILL ADDR {address}"), ONE);
    expect_end(second, b"");
    assert_eq!(all(asker), [ids[0], ids[2], ids[3]]);
    run(
        asker,
        &format!("CLIENT KILL LADDR 127.0.0.1:{}", server.port()),
        TWO,
    );
    expect_end(third, b"");
    expect_end(fourth, b"");
    assert_eq!(all(asker), [ids[0]]);
}

#[test]
fn a_user() {
    let (_server, mut connections, ids) = start(2);
    let [asker, other] = &mut connections[..] else {
        unreachable!()
    };
    run(
        asker,
        "CLIENT KILL USER nobody",
        b"-ERR No such user 'nobody'\r\n",
    );
    assert_eq!(all(asker), ids);
    run(asker, "CLIENT KILL USER default", ONE);
    expect_end(other, b"");
    assert_eq!(all(asker), [ids[0]]);
}

#[test]
fn skipme() {
    let (_server, mut connections, ids) = start(4);
    let [asker, second, third, last] = &mut connections[..] else {
        unreachable!()
    };
    run(asker, &format!("CLIENT KILL ID {}", ids[0]), NONE);
    run(
        asker,
        &format!("CLIENT KILL ID {} SKIPME yes", ids[0]),
        NONE,
    );
    run(
        asker,
        &format!("CLIENT KILL SKIPME YES ID {} {}", ids[0], ids[1]),
        ONE,
    );
    expect_end(second, b"");
    run(asker, "CLIENT KILL TYPE normal ID 999999 SKIPME no", NONE);
    assert_eq!(all(asker), [ids[0], ids[2], ids[3]]);
    run(
        asker,
        &format!("CLIENT KILL skipme no ID {} {}", ids[0], ids[2]),
        TWO,
    );
    expect_end(asker, b"");
    expect_end(third, b"");
    assert_eq!(all(last), [ids[3]]);
}

#[test]
fn skipme_alone() {
    let (_server, mut connections, ids) = start(3);
    let (asker, others) = connections.split_first_mut().unwrap();
    run(asker, "CLIENT KILL SKIPME yes", TWO);
    for other in others {
        expect_end(other, b"");
    }
    assert_eq!(all(asker), [ids[0]]);
}

#[test]
fn maxage() {
    let (_server, mut connections, ids) = start(2);
    let [asker, other] = &mut connections[..] else {
        unreachable!()
    };
    run(asker, "CLIENT KILL MAXAGE 100000", NONE);
    wait_for_a_second(asker, ids[1], "age");
    run(
        asker,
        &format!("CLIENT KILL ID {} MAXAGE 100000", ids[1]),
        NONE,
    );
    assert_eq!(all(asker), ids);
    run(asker, "CLIENT KILL MAXAGE 1", ONE);
    expect_end(other, b"");
    assert_eq!(all(asker), [ids[0]]);
}

#[test]
fn several_filters_together() {
    let (server, mut connections, ids) = start(4);
    let [asker, second, third, fourth] = &mut connections[..] else {
        unreachable!()
    };
    let address = address(third);
    run(
        asker,
        &format!("CLIENT KILL ID {} TYPE pubsub", ids[1]),
        NONE,
    );
    run(
        asker,
        &format!("CLIENT KILL ID {} ADDR {address}", ids[1]),
        NONE,
    );
    let line = format!(
        "CLIENT KILL ID {} {} TYPE normal ADDR {address} LADDR 127.0.0.1:{} USER default SKIPME yes",
        ids[1],
        ids[2],
        server.port()
    );
    run(asker, &line, ONE);
    expect_end(third, b"");
    assert_eq!(all(asker), [ids[0], ids[1], ids[3]]);
    run(
        asker,
        &format!("CLIENT KILL ID {} ID {}", ids[1], ids[3]),
        TWO,
    );
    expect_end(second, b"");
    expect_end(fourth, b"");
}

#[test]
fn filters_that_client_list_also_has() {
    let (_server, mut connections, ids) = start(5);
    let (asker, others) = connections.split_first_mut().unwrap();
    run(&mut others[0], "CLIENT SETNAME app", OK);
    run(&mut others[1], "SELECT 3", OK);
    run(&mut others[2], "MULTI", OK);
    for line in [
        "NAME other",
        "DB 4",
        "FLAGS b",
        "IP 127.0.0.2",
        "IDLE 100000",
    ] {
        run(asker, &format!("CLIENT KILL {line}"), NONE);
    }
    for (number, line) in ["NAME app", "DB 3", "FLAGS x"].into_iter().enumerate() {
        run(asker, &format!("CLIENT KILL {line}"), ONE);
        expect_end(&mut others[number], b"");
    }
    run(asker, &format!("CLIENT KILL NOT-ID {}", ids[4]), NONE);
    run(asker, "CLIENT KILL NOT-TYPE normal", NONE);
    assert_eq!(all(asker), [ids[0], ids[4]]);
    run(asker, "CLIENT KILL NOT-NAME app", ONE);
    expect_end(&mut others[3], b"");
}

#[test]
fn errors() {
    let id = "client-id should be greater than 0";
    check_errors(&[
        ("ID x", SYNTAX),
        ("ID 999999 x", SYNTAX),
        ("ID 0", id),
        ("ID -1", id),
        ("TYPE nope", "Unknown client type 'nope'"),
        ("USER nobody", "No such user 'nobody'"),
        ("SKIPME maybe", SYNTAX),
        ("MAXAGE x", "maxage is not an integer or out of range"),
        ("MAXAGE 0", "maxage should be greater than 0"),
        ("MAXAGE -1", "maxage should be greater than 0"),
        ("NOPE 1", SYNTAX),
        ("ID 999999 NOPE 1", SYNTAX),
        ("ID 999999 TYPE", SYNTAX),
        ("ID 999999 SKIPME", SYNTAX),
        ("127.0.0.1:1 127.0.0.1:2 127.0.0.1:3", SYNTAX),
    ]);
}

#[test]
fn no_arguments() {
    on_connection(|connection| {
        let error = b"-ERR wrong number of arguments for 'client|kill' command\r\n";
        run(connection, "CLIENT KILL", error);
    });
}

#[test]
fn an_error_kills_nobody() {
    let (_server, mut connections, ids) = start(2);
    let asker = &mut connections[0];
    let line = format!("CLIENT KILL ID {} TYPE nope", ids[1]);
    run(asker, &line, b"-ERR Unknown client type 'nope'\r\n");
    assert_eq!(all(asker), ids);
    run(&mut connections[1], "PING", b"+PONG\r\n");
}

#[test]
fn a_client_that_waits_takes_no_element() {
    let (server, mut connections, ids) = start(1);
    let asker = &mut connections[0];
    for (wait, add, count) in [
        ("BLPOP list 0", "RPUSH list one", "LLEN list"),
        ("BLMOVE from to LEFT LEFT 0", "RPUSH from one", "LLEN from"),
        ("BZPOPMIN sorted 0", "ZADD sorted 1 one", "ZCARD sorted"),
    ] {
        let mut other = server.connect("waits: ");
        let id = id(&mut other);
        let words: Vec<_> = wait.split(' ').map(str::as_bytes).collect();
        other.send(&request(&words));
        wait_until_blocked(asker, id);
        run(asker, &format!("CLIENT KILL ID {id}"), ONE);
        assert_eq!(all(asker), ids, "{wait}");
        run(asker, add, ONE);
        run(asker, count, ONE);
        expect_end(&mut other, b"");
    }
}

#[test]
fn the_next_client_that_waits_gets_the_element() {
    let (_server, mut connections, ids) = start(3);
    let [asker, first, second] = &mut connections[..] else {
        unreachable!()
    };
    let wait = request(&[b"BLPOP", b"list", b"0"]);
    first.send(&wait);
    wait_until_blocked(asker, ids[1]);
    second.send(&wait);
    wait_until_blocked(asker, ids[2]);
    let address = address_in_list(asker, ids[1]);
    run(asker, &format!("CLIENT KILL {address}"), OK);
    run(asker, "RPUSH list one", ONE);
    second.expect_reply(&[b"*2\r\n".to_vec(), bulk(b"list"), bulk(b"one")].concat());
    expect_end(first, b"");
}

#[test]
fn a_subscribed_client_gets_no_message() {
    let (_server, mut connections, ids) = start(2);
    let [asker, other] = &mut connections[..] else {
        unreachable!()
    };
    run(other, "SUBSCRIBE c", &subscribed("subscribe", "c", 1));
    run(other, "PSUBSCRIBE c*", &subscribed("psubscribe", "c*", 2));
    run(other, "SSUBSCRIBE s", &subscribed("ssubscribe", "s", 1));
    run(asker, &format!("CLIENT KILL ID {}", ids[1]), ONE);
    assert_eq!(listed(asker, "TYPE pubsub"), []);
    run(asker, "PUBLISH c text", NONE);
    run(asker, "SPUBLISH s text", NONE);
    run(asker, "PUBSUB CHANNELS", b"*0\r\n");
    run(asker, "PUBSUB NUMPAT", NONE);
    expect_end(other, b"");
}

#[test]
fn a_client_in_a_transaction() {
    let (_server, mut connections, ids) = start(2);
    let [asker, other] = &mut connections[..] else {
        unreachable!()
    };
    run(other, "WATCH key", OK);
    run(other, "MULTI", OK);
    run(other, "SET key value", QUEUED);
    run(asker, &format!("CLIENT KILL ID {}", ids[1]), ONE);
    assert_eq!(all(asker), [ids[0]]);
    run(asker, "GET key", MISSING);
    expect_end(other, b"");
}

#[test]
fn a_client_that_monitors() {
    let (_server, mut connections, ids) = start(2);
    let [asker, other] = &mut connections[..] else {
        unreachable!()
    };
    run(other, "MONITOR", OK);
    run(asker, &format!("CLIENT KILL ID {}", ids[1]), ONE);
    assert_eq!(all(asker), [ids[0]]);
    let (_, closed) = other.receive_for(LIMIT);
    assert!(closed, "the connection is still open");
}

#[test]
fn a_client_that_does_not_read_its_replies() {
    const SIZE: usize = 1_000_000;
    const COUNT: usize = 40;
    let (_server, mut connections, ids) = start(2);
    let [asker, other] = &mut connections[..] else {
        unreachable!()
    };
    exchange(asker, &request(&[b"SET", b"big", &vec![b'v'; SIZE]]), OK);
    other.send(&request(&[b"GET", b"big"]).repeat(COUNT));
    let deadline = Instant::now() + LIMIT;
    while field(
        &read_text(asker, &format!("CLIENT LIST ID {}", ids[1])),
        "cmd",
    ) != "get"
    {
        assert!(Instant::now() < deadline, "GET does not run");
        sleep(Duration::from_millis(10));
    }
    run(asker, &format!("CLIENT KILL ID {}", ids[1]), ONE);
    assert_eq!(all(asker), [ids[0]]);
    let mut length = 0;
    loop {
        let (received, closed) = other.receive_for(LIMIT);
        length += received.len();
        if closed {
            break;
        }
        assert!(!received.is_empty(), "the connection is still open");
    }
    assert!(length < COUNT * SIZE, "all the replies came");
}

#[test]
fn a_client_that_kills_itself_gets_its_reply() {
    let (server, mut connections, ids) = start(1);
    let asker = &mut connections[0];
    for (arguments, reply) in [
        ("{address}", OK),
        ("ID {id} SKIPME no", ONE),
        ("ADDR {address} SKIPME no", ONE),
        ("SKIPME no TYPE normal ID {id}", ONE),
    ] {
        let mut other = server.connect("kills itself: ");
        let line = read_text(&mut other, "CLIENT INFO");
        let arguments = arguments
            .replace("{id}", field(&line, "id"))
            .replace("{address}", field(&line, "addr"));
        run(&mut other, &format!("CLIENT KILL {arguments}"), reply);
        expect_end(&mut other, b"");
        assert_eq!(all(asker), ids, "{arguments}");
    }
}

#[test]
fn commands_after_the_own_end_do_not_run() {
    let (_server, mut connections, ids) = start(2);
    let [asker, other] = &mut connections[..] else {
        unreachable!()
    };
    let id = ids[1].to_string();
    let end = request(&[b"CLIENT", b"KILL", b"ID", id.as_bytes(), b"SKIPME", b"no"]);
    let before = request(&[b"SET", b"before", b"value"]);
    let after = request(&[b"SET", b"after", b"value"]);
    other.send(&[before, end, after].concat());
    other.expect_reply(&[OK, ONE].concat());
    expect_end(other, b"");
    run(asker, "EXISTS before", ONE);
    run(asker, "EXISTS after", NONE);
}

#[test]
fn a_client_that_kills_itself_in_a_transaction() {
    let (_server, mut connections, ids) = start(2);
    let [asker, other] = &mut connections[..] else {
        unreachable!()
    };
    run(other, "MULTI", OK);
    run(other, "SET before value", QUEUED);
    run(
        other,
        &format!("CLIENT KILL ID {} SKIPME no", ids[1]),
        QUEUED,
    );
    run(other, "SET after value", QUEUED);
    other.send(&request(&[b"EXEC"]));
    expect_end(other, b"*3\r\n+OK\r\n:1\r\n");
    run(asker, "EXISTS before after", TWO);
    assert_eq!(all(asker), [ids[0]]);
}

#[test]
fn a_kill_in_a_transaction() {
    let (_server, mut connections, ids) = start(2);
    let [asker, other] = &mut connections[..] else {
        unreachable!()
    };
    run(asker, "MULTI", OK);
    run(asker, &format!("CLIENT KILL ID {}", ids[1]), QUEUED);
    run(asker, "PING", QUEUED);
    run(asker, "EXEC", b"*2\r\n:1\r\n+PONG\r\n");
    expect_end(other, b"");
    assert_eq!(all(asker), [ids[0]]);
}
