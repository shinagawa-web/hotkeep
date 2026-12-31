use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const EMPTY: &[u8] = b"*0\r\n";

fn start() -> (OwnServer, Connection) {
    let server = start_server();
    let mut connection = server.connect("");
    let line = "CONFIG SET hotkeys-top-k 16 hotkeys-sampling-percentage 100";
    run(&mut connection, line, OK);
    (server, connection)
}

fn receive(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn hot_keys(connection: &mut Connection) -> Vec<String> {
    connection.send(&request(&[b"HOTKEYS", b"GET"]));
    let count = receive(connection)[1..].parse::<usize>().unwrap();
    let keys = (0..count).map(|_| [(); 11].map(|()| receive(connection))[4].clone());
    keys.collect()
}

fn read_both(connection: &mut Connection) {
    run(connection, "SELECT 1", OK);
    run(connection, "GET other", b"$-1\r\n");
    run(connection, "SELECT 0", OK);
    run(connection, "GET hot", b"$-1\r\n");
}

fn heat(connection: &mut Connection) {
    let deadline = Instant::now() + PATIENCE;
    while hot_keys(connection).len() < 2 {
        assert!(Instant::now() < deadline, "no hot keys were reported");
        read_both(connection);
        sleep(PAUSE);
    }
    read_both(connection);
}

#[test]
fn hot_keys_are_forgotten_when_all_keys_are_removed() {
    let (_server, mut connection) = start();
    heat(&mut connection);
    run(&mut connection, "FLUSHALL", OK);
    run(&mut connection, "HOTKEYS GET", EMPTY);
    sleep(Duration::from_secs(1));
    run(&mut connection, "HOTKEYS GET", EMPTY);
}

#[test]
fn hot_keys_of_an_emptied_database_are_forgotten() {
    let (_server, mut connection) = start();
    let deadline = Instant::now() + PATIENCE;
    loop {
        heat(&mut connection);
        run(&mut connection, "FLUSHDB", OK);
        let left = hot_keys(&mut connection);
        assert!(!left.contains(&"hot".into()), "{left:?}");
        if left == ["other"] {
            break;
        }
        assert!(Instant::now() < deadline, "the other key is gone too");
    }
}

#[test]
fn hot_keys_are_forgotten_when_none_are_collected() {
    let (_server, mut connection) = start();
    heat(&mut connection);
    run(&mut connection, "CONFIG SET hotkeys-top-k 0", OK);
    run(&mut connection, "HOTKEYS GET", EMPTY);
    run(&mut connection, "CONFIG SET hotkeys-top-k 16", OK);
    run(&mut connection, "HOTKEYS GET", EMPTY);
}
