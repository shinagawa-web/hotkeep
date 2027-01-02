use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const SIZE: usize = 300_000;
const RECEIVED: &str = "total_net_repl_input_bytes";
const SENT: &str = "total_net_repl_output_bytes";
const RATES: [&str; 2] = [
    "instantaneous_input_repl_kbps",
    "instantaneous_output_repl_kbps",
];

fn information(connection: &mut Connection) -> String {
    connection.send(&request(&[b"INFO", b"everything"]));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn number(text: &str, name: &str) -> f64 {
    let mut fields = text.lines().filter_map(|line| line.split_once(':'));
    let found = fields.find(|(field, _)| *field == name);
    let value = found.unwrap_or_else(|| panic!("no {name} in {text}")).1;
    value.parse().unwrap()
}

fn wait_for(connection: &mut Connection, is_done: impl Fn(&str) -> bool) -> String {
    let deadline = Instant::now() + LIMIT;
    loop {
        let text = information(connection);
        if is_done(&text) {
            return text;
        }
        assert!(Instant::now() < deadline, "it does not happen: {text}");
        sleep(PAUSE);
    }
}

fn set_noise(connection: &mut Connection, key: &str, mut seed: u32) {
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 24) as u8
    };
    let value: Vec<_> = (0..SIZE).map(|_| next()).collect();
    connection.send(&request(&[b"SET", key.as_bytes(), &value]));
    connection.expect_reply(OK);
}

fn expect_traffic(primary: &OwnServer, replica: &OwnServer) {
    let [primary, replica] = [primary, replica].map(|server| server.connect(""));
    let (mut primary, mut replica) = (primary, replica);
    for connection in [&mut primary, &mut replica] {
        let text = information(connection);
        let zero = [RECEIVED, SENT, RATES[0], RATES[1]].map(|name| number(&text, name));
        assert_eq!(zero, [0.0; 4]);
    }
    set_noise(&mut primary, "first", 1);
    let port = information(&mut primary);
    let port = number(&port, "tcp_port");
    run(&mut replica, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
    wait_for(&mut replica, |text| text.contains("master_link_status:up"));
    let least = SIZE as f64;
    let first = wait_for(&mut replica, |text| number(text, RECEIVED) >= least);
    assert!(number(&first, RECEIVED) < 1.5 * least, "{first}");
    assert!(number(&first, "total_net_input_bytes") >= number(&first, RECEIVED));
    set_noise(&mut primary, "second", 2);
    let more = |text: &str| number(text, RECEIVED) >= 2.0 * least && number(text, RATES[0]) > 0.0;
    let text = wait_for(&mut replica, more);
    assert!(number(&text, RECEIVED) < 2.5 * least, "{text}");
    assert_eq!([SENT, RATES[1]].map(|name| number(&text, name)), [0.0; 2]);
    let more = |text: &str| number(text, SENT) >= 2.0 * least && number(text, RATES[1]) > 0.0;
    let text = wait_for(&mut primary, more);
    assert!(number(&text, SENT) < 2.5 * least, "{text}");
    assert!(number(&text, "total_net_output_bytes") >= number(&text, SENT));
    assert_eq!(
        [RECEIVED, RATES[0]].map(|name| number(&text, name)),
        [0.0; 2]
    );
    run(&mut primary, "CONFIG RESETSTAT", OK);
    assert!(number(&information(&mut primary), SENT) < 1000.0);
}

#[test]
fn bytes_between_a_primary_and_a_replica() {
    expect_traffic(&start_server(), &start_server());
}

#[test]
fn bytes_to_a_replica_that_speaks_as_valkey() {
    let server = start_server();
    let connection = &mut server.connect("");
    set_noise(connection, "first", 3);
    let mut replica = server.connect("replica: ");
    replica.send(&request(&[b"PSYNC", b"?", b"-1"]));
    replica.expect_reply(b"+FULLRESYNC ");
    let least = SIZE as f64;
    let text = wait_for(connection, |text| number(text, SENT) >= least);
    let id = text
        .lines()
        .find_map(|line| line.strip_prefix("master_replid:"));
    drop(replica);
    wait_for(connection, |text| text.contains("connected_slaves:0"));
    run(connection, "CONFIG RESETSTAT", OK);
    set_noise(connection, "second", 4);
    let mut replica = server.connect("replica: ");
    replica.send(&request(&[b"PSYNC", id.unwrap().as_bytes(), b"1"]));
    replica.expect_reply(b"+CONTINUE\r\n");
    let text = wait_for(connection, |text| number(text, SENT) >= least);
    assert!(number(&text, SENT) < 1.5 * least, "{text}");
}
