use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, array, free_port, request, run};
use support::{start_cluster_with_replicas, start_server, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const NAME: &str = "cluster-replica-priority";

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&[request(&words), request(&[b"PING"])].concat());
    let mut lines = Vec::new();
    while lines.last().is_none_or(|line| line != "+PONG") {
        lines.push(receive_line(connection));
    }
    lines.pop();
    lines.join(" ")
}

fn expect_setting(connection: &mut Connection, value: &str) {
    let line = format!("CONFIG GET {NAME}");
    run(connection, &line, &array(&[NAME, value]));
}

fn expect_first(lowest: usize) {
    let mut servers = start_cluster_with_replicas(3, &[0, 0]);
    for (at, priority) in [(3, 7), (4, 7)] {
        let priority = priority * usize::from(at != lowest);
        let mut replica = servers[at].connect("replica: ");
        run(&mut replica, &format!("CONFIG SET {NAME} {priority}"), OK);
    }
    run(&mut servers[0].connect(""), "SET b 1", OK);
    sleep(Duration::from_secs(2));
    let mut connection = servers[lowest].connect("lowest: ");
    let mut other = servers[7 - lowest].connect("other: ");
    drop(servers.remove(0));
    let deadline = Instant::now() + LONGEST_WAIT;
    while !ask(&mut connection, "INFO replication").contains("role:master") {
        let info = ask(&mut other, "INFO replication");
        assert!(info.contains("role:slave"), "{info}");
        assert!(Instant::now() < deadline, "it does not take over");
        sleep(PAUSE);
    }
}

#[test]
fn the_setting_can_be_read_and_changed() {
    let server = start_server();
    let mut connection = server.connect("");
    expect_setting(&mut connection, "0");
    for value in ["1", "2147483647", "0"] {
        run(&mut connection, &format!("CONFIG SET {NAME} {value}"), OK);
        expect_setting(&mut connection, value);
    }
    let limits = "argument must be between 0 and 2147483647 inclusive";
    let no_number = "argument couldn't be parsed into an integer";
    for (value, reason) in [("-1", limits), ("2147483648", limits), ("x", no_number)] {
        let start = "-ERR CONFIG SET failed (possibly related to argument";
        let error = format!("{start} '{NAME}') - {reason}\r\n");
        let line = format!("CONFIG SET {NAME} {value}");
        run(&mut connection, &line, error.as_bytes());
    }
}

#[test]
fn from_the_file_and_written_to_it() {
    let file = format!("hotkeep-replica-order-{}", free_port().unwrap());
    let path = std::env::temp_dir().join(file);
    fs::write(&path, format!("{NAME} 3\n")).unwrap();
    let server = start_server_with(&[path.to_str().unwrap()], &[]);
    let mut connection = server.connect("");
    expect_setting(&mut connection, "3");
    run(&mut connection, &format!("CONFIG SET {NAME} 4"), OK);
    run(&mut connection, "CONFIG REWRITE", OK);
    let text = fs::read_to_string(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(text.lines().next(), Some(&*format!("{NAME} 4")));
}

#[test]
fn the_lowest_number_takes_over_first() {
    expect_first(3);
}

#[test]
fn the_lowest_number_takes_over_first_in_the_other_order() {
    expect_first(4);
}
