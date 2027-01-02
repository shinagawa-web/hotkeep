use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, request, start_server};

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

#[test]
fn the_line_of_a_replica_ends_with_its_type() {
    let server = start_server();
    let connection = &mut server.connect("");
    let text = ask(connection, "INFO replication");
    assert_eq!(find(&text, "replicas_waiting_psync"), "0");
    expect_order(
        &text,
        &[
            "connected_slaves",
            "replicas_waiting_psync",
            "master_replid",
        ],
    );
    let mut replica = server.connect("replica: ");
    replica.send(&request(&[b"REPLCONF", b"listening-port", b"4321"]));
    replica.expect_reply(b"+OK\r\n");
    replica.send(&request(&[b"PSYNC", b"?", b"-1"]));
    replica.expect_reply(b"+FULLRESYNC ");
    let text = wait_for(connection, "INFO replication", |text| {
        text.contains("\r\nslave0:")
    });
    let line = find(&text, "slave0");
    assert!(line.starts_with("ip=127.0.0.1,port=4321,state="), "{line}");
    assert!(line.ends_with(",type=replica"), "{line}");
    expect_order(
        &text,
        &["connected_slaves", "slave0", "replicas_waiting_psync"],
    );
    assert_eq!(find(&text, "replicas_waiting_psync"), "0");
}

#[test]
fn the_line_of_a_server_that_follows_ends_with_its_type() {
    let servers = [start_server(), start_server()];
    let [primary, replica] = &mut [0, 1].map(|number: usize| servers[number].connect(""));
    let port = servers[0].port().to_string();
    replica.send(&request(&[b"REPLICAOF", b"127.0.0.1", port.as_bytes()]));
    replica.expect_reply(b"+OK\r\n");
    let text = wait_for(primary, "INFO replication", |text| {
        text.contains("state=online")
    });
    let line = find(&text, "slave0");
    let start = format!(
        "ip=127.0.0.1,port={},state=online,offset=",
        servers[1].port()
    );
    assert!(line.starts_with(&start), "{line}");
    assert!(line.ends_with(",type=replica"), "{line}");
    assert_eq!(
        find(&ask(replica, "INFO replication"), "replicas_waiting_psync"),
        "0"
    );
}
