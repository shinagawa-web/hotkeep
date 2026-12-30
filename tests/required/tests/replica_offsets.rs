use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);

fn read_replication(connection: &mut Connection) -> String {
    connection.send(&request(&[b"INFO", b"replication"]));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn field(connection: &mut Connection, name: &str) -> String {
    let text = read_replication(connection);
    let mut fields = text.lines().filter_map(|line| line.split_once(':'));
    let found = fields.find(|(field, _)| *field == name);
    found
        .unwrap_or_else(|| panic!("no {name} in {text}"))
        .1
        .into()
}

fn offset(connection: &mut Connection) -> u64 {
    field(connection, "master_repl_offset").parse().unwrap()
}

fn start_pair() -> ([OwnServer; 2], Connection, Connection) {
    let servers = [start_server(), start_server()];
    let primary = servers[0].connect("primary: ");
    let mut replica = servers[1].connect("replica: ");
    let port = servers[0].port();
    run(&mut replica, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
    let deadline = Instant::now() + LIMIT;
    while field(&mut replica, "master_link_status") != "up" {
        assert!(Instant::now() < deadline, "the replica is not connected");
        sleep(PAUSE);
    }
    (servers, primary, replica)
}

fn wait_for_offsets(pair: [&mut Connection; 2], is_reached: impl Fn([u64; 2]) -> bool) {
    let [primary, replica] = pair;
    let deadline = Instant::now() + LIMIT;
    loop {
        let offsets = [offset(primary), offset(replica)];
        if is_reached(offsets) {
            return;
        }
        assert!(Instant::now() < deadline, "{offsets:?}");
        sleep(PAUSE);
    }
}

#[test]
fn a_replica_has_an_offset_without_any_write() {
    let (_servers, mut primary, mut replica) = start_pair();
    wait_for_offsets([&mut primary, &mut replica], |offsets| {
        !offsets.contains(&0)
    });
}

#[test]
fn a_replica_reaches_the_offset_of_its_primary() {
    let (_servers, mut primary, mut replica) = start_pair();
    let before = offset(&mut primary);
    run(&mut primary, "SET key value", OK);
    assert!(offset(&mut primary) > before);
    wait_for_offsets([&mut primary, &mut replica], |[one, other]| one == other);
}
