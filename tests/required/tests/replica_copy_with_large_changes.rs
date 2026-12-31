use std::time::{Duration, Instant};
use support::{Connection, OK, bulk, request, run, set, set_many, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const KEYS: usize = 20_000;
const ROUNDS: usize = 200;
const SIZE: usize = 100_000;

fn receive(connection: &mut Connection) -> Vec<u8> {
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let size = str::from_utf8(&reply[1..reply.len() - 2]).unwrap_or_default();
    if let (b'$', Ok(size)) = (reply[0], size.parse::<usize>()) {
        reply.extend(connection.receive_exactly(size + 2));
    }
    reply
}

fn wait_for(connection: &mut Connection, line: &str, expected: &[u8]) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let deadline = Instant::now() + PATIENCE;
    loop {
        connection.send(&request(&words));
        if receive(connection) == expected {
            return;
        }
        assert!(Instant::now() < deadline, "{line}: another reply");
        std::thread::sleep(PAUSE);
    }
}

fn value(round: usize) -> Vec<u8> {
    format!("{round:05}").repeat(SIZE / 5).into_bytes()
}

#[test]
fn large_changes_during_a_copy_arrive_in_order() {
    let [primary, replica] = [start_server(), start_server()];
    let mut writer = primary.connect("primary: ");
    let mut reader = replica.connect("replica: ");
    set_many(&mut writer, "key", 0..KEYS, 100);
    let line = format!("REPLICAOF 127.0.0.1 {}", primary.port());
    run(&mut reader, &line, OK);
    for round in 0..ROUNDS {
        for database in ["SELECT 3", "SELECT 0"] {
            run(&mut writer, database, OK);
            set(&mut writer, b"large", &value(round));
            set(
                &mut writer,
                &support::key("large", round % 7),
                &value(round),
            );
        }
    }
    run(&mut writer, "SET last yes", OK);
    wait_for(&mut reader, "GET last", &bulk(b"yes"));
    for (database, count) in [("SELECT 0", KEYS + 9), ("SELECT 3", 8)] {
        wait_for(&mut reader, database, OK);
        wait_for(&mut reader, "DBSIZE", format!(":{count}\r\n").as_bytes());
        wait_for(&mut reader, "GET large", &bulk(&value(ROUNDS - 1)));
        for round in ROUNDS - 7..ROUNDS {
            let name = String::from_utf8(support::key("large", round % 7)).unwrap();
            wait_for(&mut reader, &format!("GET {name}"), &bulk(&value(round)));
        }
    }
}
