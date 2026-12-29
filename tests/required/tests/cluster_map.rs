use std::collections::BTreeSet;
use std::sync::{LazyLock, PoisonError, RwLock};
use support::{
    Connection, MISSING, OK, OwnServer, array, bulk, exchange, get, request, run, set,
    start_cluster,
};

const RANGES: [(i64, i64); 3] = [(0, 5460), (5461, 10921), (10922, 16383)];
const CROSS_SLOT: &[u8] = b"-CROSSSLOT Keys in request don't hash to the same slot\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";

static CLUSTER: LazyLock<Vec<OwnServer>> = LazyLock::new(|| start_cluster(3));
static DATA: RwLock<()> = RwLock::new(());

#[derive(Debug, PartialEq)]
enum Value {
    Number(i64),
    Text(String),
    Verbatim(String),
    List(Vec<Value>),
    Map(Vec<(Value, Value)>),
}

impl Value {
    fn number(&self) -> i64 {
        match self {
            Value::Number(number) => *number,
            other => panic!("expected a number, received {other:?}"),
        }
    }

    fn text(&self) -> &str {
        match self {
            Value::Text(text) => text,
            other => panic!("expected a text, received {other:?}"),
        }
    }

    fn list(&self) -> &[Value] {
        match self {
            Value::List(values) => values,
            other => panic!("expected a list, received {other:?}"),
        }
    }

    fn field(&self, name: &str, protocol: u8) -> &Value {
        let found = match self {
            Value::List(values) if protocol == 2 => values
                .chunks(2)
                .find(|pair| pair[0].text() == name)
                .map(|pair| &pair[1]),
            Value::Map(pairs) if protocol == 3 => pairs
                .iter()
                .find(|(field, _)| field.text() == name)
                .map(|(_, value)| value),
            _ => None,
        };
        found.unwrap_or_else(|| panic!("no field {name} for protocol {protocol} in {self:?}"))
    }
}

fn connect(number: usize) -> Connection {
    CLUSTER[number].connect(&format!("server {number}: "))
}

fn connect_all() -> [Connection; 3] {
    [0, 1, 2].map(connect)
}

fn with_data(exchanges: impl FnOnce([Connection; 3])) {
    let _shared = DATA.read().unwrap_or_else(PoisonError::into_inner);
    exchanges(connect_all());
}

fn moved(slot: u16, number: usize) -> Vec<u8> {
    let port = CLUSTER[number].port();
    format!("-MOVED {slot} 127.0.0.1:{port}\r\n").into_bytes()
}

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().to_string()
}

fn receive_text(connection: &mut Connection, length: i64) -> String {
    let mut text = String::from_utf8(connection.receive_exactly(length as usize + 2)).unwrap();
    text.truncate(length as usize);
    text
}

fn receive_value(connection: &mut Connection) -> Value {
    let line = receive_line(connection);
    let (kind, rest) = line.split_at(1);
    let number = rest.parse().unwrap_or_else(|_| panic!("received {line:?}"));
    match kind {
        ":" => Value::Number(number),
        "$" => Value::Text(receive_text(connection, number)),
        "=" => {
            let text = receive_text(connection, number);
            Value::Verbatim(text.strip_prefix("txt:").unwrap().into())
        }
        "*" => Value::List((0..number).map(|_| receive_value(connection)).collect()),
        "%" => {
            let pairs = (0..number).map(|_| (receive_value(connection), receive_value(connection)));
            Value::Map(pairs.collect())
        }
        _ => panic!("received {line:?}"),
    }
}

fn ask(connection: &mut Connection, line: &str) -> Value {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    receive_value(connection)
}

fn ask_lines(connection: &mut Connection, line: &str, protocol: u8) -> String {
    match (ask(connection, line), protocol) {
        (Value::Text(text), 2) | (Value::Verbatim(text), 3) => text,
        (other, _) => panic!("{line} with protocol {protocol} was answered {other:?}"),
    }
}

fn use_protocol(connection: &mut Connection, protocol: u8) -> Value {
    ask(connection, &format!("HELLO {protocol}"))
}

fn server_ids() -> [String; 3] {
    connect_all().map(|mut connection| ask(&mut connection, "CLUSTER MYID").text().to_string())
}

fn on_every_server_in_both_protocols(exchanges: impl Fn(&mut Connection, usize, u8)) {
    for (number, mut connection) in connect_all().into_iter().enumerate() {
        for protocol in [2, 3] {
            println!("server {number}, protocol {protocol}");
            use_protocol(&mut connection, protocol);
            exchanges(&mut connection, number, protocol);
        }
    }
}

#[test]
fn a_key_of_another_server_is_moved() {
    with_data(|[mut first, mut second, mut third]| {
        for line in [
            "GET foo",
            "SET foo 1",
            "DEL foo",
            "INCR foo",
            "HGETALL foo",
            "EXPIRE foo 10",
        ] {
            run(&mut first, line, &moved(12182, 2));
            run(&mut second, line, &moved(12182, 2));
        }
        run(&mut first, "GET c", &moved(7365, 1));
        run(&mut third, "SET c 1", &moved(7365, 1));
        run(&mut second, "LPUSH b 1", &moved(3300, 0));
        run(&mut third, "GET foo", MISSING);
    });
}

#[test]
fn several_keys_of_one_slot_are_moved_together() {
    with_data(|[mut first, _, _]| {
        for line in [
            "MGET foo {foo}1",
            "MSET foo 1 {foo}1 2",
            "DEL foo {foo}1 {foo}2",
            "EXISTS foo foo",
            "RENAME foo {foo}1",
            "SUNIONSTORE {foo}1 {foo}2 {foo}3",
        ] {
            run(&mut first, line, &moved(12182, 2));
        }
    });
}

#[test]
fn keys_of_two_slots_are_refused_even_on_one_server() {
    with_data(|[mut first, _, _]| {
        for line in [
            "MGET b hello",
            "MSET b 1 hello 2",
            "DEL b hello",
            "RENAME b hello",
            "SINTER b b hello",
        ] {
            run(&mut first, line, CROSS_SLOT);
        }
        run(&mut first, "EXISTS b hello", CROSS_SLOT);
        run(&mut first, "GET hello", MISSING);
    });
}

#[test]
fn two_slots_are_refused_before_a_key_is_moved() {
    with_data(|[mut first, mut second, _]| {
        run(&mut first, "MGET foo b", CROSS_SLOT);
        run(&mut first, "MGET b foo", CROSS_SLOT);
        run(&mut first, "MGET foo a", CROSS_SLOT);
        run(&mut second, "MSET foo 1 b 2", CROSS_SLOT);
    });
}

#[test]
fn wrong_commands_are_refused_before_a_key_is_moved() {
    with_data(|[mut first, _, _]| {
        let arguments = b"-ERR wrong number of arguments for 'get' command\r\n";
        run(&mut first, "GET foo b", arguments);
        let unknown = b"-ERR unknown command 'NOSUCH', with args beginning with: 'foo' \r\n";
        run(&mut first, "NOSUCH foo", unknown);
    });
}

#[test]
fn keys_with_the_same_tag_are_used_together() {
    with_data(|[mut first, _, mut third]| {
        run(&mut third, "MSET {foo}tag1 1 x{foo}tag2 2", OK);
        let values = array(&["1", "2"]);
        run(&mut third, "MGET {foo}tag1 x{foo}tag2", &values);
        run(&mut first, "GET x{foo}tag2", &moved(12182, 2));
        run(&mut third, "DEL {foo}tag1 x{foo}tag2", b":2\r\n");
    });
}

#[test]
fn a_key_is_read_where_moved_points() {
    with_data(|[mut first, _, _]| {
        for (key, slot, owner) in [
            ("{b}way", 3300, 0),
            ("{c}way", 7365, 1),
            ("{a}way", 15495, 2),
        ] {
            set(&mut connect(owner), key.as_bytes(), key.as_bytes());
            first.send(&request(&[b"GET", key.as_bytes()]));
            if owner == 0 {
                first.expect_reply(&bulk(key.as_bytes()));
                continue;
            }
            let line = receive_line(&mut first);
            let words: Vec<_> = line.split(' ').collect();
            assert_eq!(words[..2], ["-MOVED", &slot.to_string()]);
            let port = words[2].strip_prefix("127.0.0.1:").unwrap();
            let server = CLUSTER
                .iter()
                .find(|server| server.port().to_string() == port);
            let mut connection = server.unwrap().connect("where it moved: ");
            get(&mut connection, key.as_bytes(), &bulk(key.as_bytes()));
        }
    });
}

#[test]
fn cluster_slots_names_every_server() {
    let ids = server_ids();
    on_every_server_in_both_protocols(|connection, _, protocol| {
        let mut expected = b"*3\r\n".to_vec();
        for (number, (first, last)) in RANGES.iter().enumerate() {
            expected.extend(format!("*3\r\n:{first}\r\n:{last}\r\n*4\r\n").bytes());
            expected.extend(bulk(b"127.0.0.1"));
            expected.extend(format!(":{}\r\n", CLUSTER[number].port()).bytes());
            expected.extend(bulk(ids[number].as_bytes()));
            expected.extend(if protocol == 2 { b"*0\r\n" } else { b"%0\r\n" });
        }
        run(connection, "CLUSTER SLOTS", &expected);
    });
}

#[test]
fn cluster_shards_names_every_server() {
    let ids = server_ids();
    on_every_server_in_both_protocols(|connection, _, protocol| {
        let reply = ask(connection, "CLUSTER SHARDS");
        let mut shards: Vec<_> = reply.list().iter().collect();
        shards.sort_by_key(|shard| shard.field("slots", protocol).list()[0].number());
        assert_eq!(shards.len(), 3);
        for (number, shard) in shards.into_iter().enumerate() {
            let slots = shard.field("slots", protocol).list();
            let (first, last) = RANGES[number];
            assert_eq!(slots, [Value::Number(first), Value::Number(last)]);
            let [node] = shard.field("nodes", protocol).list() else {
                panic!("expected one server in {shard:?}");
            };
            let port = node.field("port", protocol).number();
            assert_eq!(port, i64::from(CLUSTER[number].port()));
            for (name, value) in [
                ("id", ids[number].as_str()),
                ("ip", "127.0.0.1"),
                ("endpoint", "127.0.0.1"),
                ("role", "master"),
                ("health", "online"),
            ] {
                assert_eq!(node.field(name, protocol).text(), value, "{name}");
            }
        }
    });
}

#[test]
fn cluster_nodes_names_every_server() {
    let ids = server_ids();
    on_every_server_in_both_protocols(|connection, asked, protocol| {
        let text = ask_lines(connection, "CLUSTER NODES", protocol);
        assert!(text.ends_with('\n'));
        assert_eq!(text.lines().count(), 3);
        for (number, id) in ids.iter().enumerate() {
            let line = text.lines().find(|line| line.starts_with(id)).unwrap();
            let fields: Vec<_> = line.split(' ').collect();
            assert_eq!(fields.len(), 9, "{line}");
            let address = format!("127.0.0.1:{}", CLUSTER[number].port());
            assert_eq!(fields[1].split('@').next(), Some(address.as_str()));
            let flags = if number == asked {
                "myself,master"
            } else {
                "master"
            };
            assert_eq!(fields[2], flags);
            assert_eq!(fields[3], "-");
            let (first, last) = RANGES[number];
            assert_eq!(fields[8], format!("{first}-{last}"));
        }
    });
}

#[test]
fn cluster_info_says_that_all_slots_are_served() {
    on_every_server_in_both_protocols(|connection, _, protocol| {
        let text = ask_lines(connection, "CLUSTER INFO", protocol);
        for expected in [
            "cluster_state:ok",
            "cluster_slots_assigned:16384",
            "cluster_slots_ok:16384",
            "cluster_slots_fail:0",
            "cluster_known_nodes:3",
            "cluster_size:3",
        ] {
            let mut lines = text.split("\r\n");
            assert!(lines.any(|line| line == expected), "{expected} in {text}");
        }
    });
}

#[test]
fn every_server_has_its_own_id() {
    let ids = server_ids();
    assert_eq!(ids, server_ids());
    assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), 3);
    for id in ids {
        assert_eq!(id.len(), 40);
        let mut letters = id.chars();
        assert!(letters.all(|letter| matches!(letter, '0'..='9' | 'a'..='f')));
    }
}

#[test]
fn info_and_hello_tell_the_cluster_mode() {
    on_every_server_in_both_protocols(|connection, _, protocol| {
        let text = ask_lines(connection, "INFO cluster", protocol);
        assert_eq!(text, "# Cluster\r\ncluster_enabled:1\r\n");
        let text = ask_lines(connection, "INFO server", protocol);
        assert!(text.contains("\r\nserver_mode:cluster\r\n"), "{text}");
        let hello = use_protocol(connection, protocol);
        assert_eq!(hello.field("mode", protocol).text(), "cluster");
        assert_eq!(hello.field("role", protocol).text(), "master");
    });
}

#[test]
fn a_moved_key_aborts_a_transaction() {
    with_data(|[mut first, _, _]| {
        run(&mut first, "MULTI", OK);
        run(&mut first, "SET {b}aborted 1", QUEUED);
        run(&mut first, "GET foo", &moved(12182, 2));
        run(&mut first, "EXEC", ABORTED);
        run(&mut first, "GET {b}aborted", MISSING);
        run(&mut first, "MULTI", OK);
        run(&mut first, "MGET b hello", CROSS_SLOT);
        run(&mut first, "EXEC", ABORTED);
    });
}

#[test]
fn exec_refuses_two_slots_of_one_server() {
    with_data(|[mut first, _, _]| {
        run(&mut first, "MULTI", OK);
        run(&mut first, "SET {b}exec 1", QUEUED);
        run(&mut first, "SET {hello}exec 2", QUEUED);
        run(&mut first, "EXEC", CROSS_SLOT);
        run(&mut first, "GET {b}exec", MISSING);
        run(&mut first, "MULTI", OK);
        run(&mut first, "SET {b}exec 1", QUEUED);
        run(&mut first, "GET {b}exec", QUEUED);
        run(&mut first, "EXEC", b"*2\r\n+OK\r\n$1\r\n1\r\n");
        run(&mut first, "DEL {b}exec", b":1\r\n");
    });
}

#[test]
fn watch_and_blocking_commands_are_moved() {
    with_data(|[mut first, mut other, _]| {
        run(&mut first, "WATCH foo", &moved(12182, 2));
        run(&mut first, "WATCH b hello", CROSS_SLOT);
        run(&mut first, "WATCH b", OK);
        run(&mut first, "MULTI", OK);
        run(&mut first, "GET {hello}watch", QUEUED);
        run(&mut first, "EXEC", b"*1\r\n$-1\r\n");
        run(&mut first, "BLPOP foo 0", &moved(12182, 2));
        run(&mut first, "BLPOP b hello 0", CROSS_SLOT);
        run(&mut other, "BLPOP {b}list 0", &moved(3300, 0));
        first.send(&request(&[b"BLPOP", b"{b}list", b"0"]));
        run(&mut connect(0), "RPUSH {b}list value", b":1\r\n");
        first.expect_reply(&array(&["{b}list", "value"]));
    });
}

#[test]
fn a_message_reaches_a_subscriber_of_another_server() {
    let [mut first, mut second, mut third] = connect_all();
    run(
        &mut third,
        "SUBSCRIBE news",
        b"*3\r\n$9\r\nsubscribe\r\n$4\r\nnews\r\n:1\r\n",
    );
    run(&mut first, "PUBLISH news one", b":0\r\n");
    third.expect_reply(&array(&["message", "news", "one"]));
    run(&mut second, "PUBLISH news two", b":0\r\n");
    third.expect_reply(&array(&["message", "news", "two"]));
    run(&mut connect(2), "PUBLISH news three", b":1\r\n");
    third.expect_reply(&array(&["message", "news", "three"]));
}

#[test]
fn whole_server_commands_see_only_their_own_server() {
    let _alone = DATA.write().unwrap_or_else(PoisonError::into_inner);
    let mut connections = connect_all();
    let keys = [vec!["b", "hello"], vec!["c"], vec!["a", "foo", "{foo}1"]];
    for (connection, keys) in connections.iter_mut().zip(&keys) {
        run(connection, "FLUSHALL", OK);
        for key in keys {
            set(connection, key.as_bytes(), b"value");
        }
    }
    for (connection, keys) in connections.iter_mut().zip(&keys) {
        let expected: BTreeSet<_> = keys.iter().map(|key| key.to_string()).collect();
        run(
            connection,
            "DBSIZE",
            format!(":{}\r\n", keys.len()).as_bytes(),
        );
        let reply = ask(connection, "KEYS *");
        let found: BTreeSet<_> = reply.list().iter().map(|key| key.text().into()).collect();
        assert_eq!(found, expected);
        let mut found = BTreeSet::new();
        let mut cursor = "0".to_string();
        loop {
            let reply = ask(connection, &format!("SCAN {cursor}"));
            let [next, keys] = reply.list() else {
                panic!("SCAN was answered {reply:?}");
            };
            found.extend(keys.list().iter().map(|key| key.text().to_string()));
            cursor = next.text().to_string();
            if cursor == "0" {
                break;
            }
        }
        assert_eq!(found, expected);
    }
    exchange(&mut connections[0], &request(&[b"FLUSHALL"]), OK);
    for (connection, size) in connections.iter_mut().zip([0, 1, 3]) {
        run(connection, "DBSIZE", format!(":{size}\r\n").as_bytes());
    }
}
