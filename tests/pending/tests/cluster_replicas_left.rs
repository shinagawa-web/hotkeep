use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, array, free_port, request, run};
use support::{start_cluster_with_replicas, start_server, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const NAME: &str = "cluster-migration-barrier";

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

fn wait_for(connection: &mut Connection, line: &str, wanted: &str) {
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        let shown = ask(connection, line);
        if shown.contains(wanted) {
            return;
        }
        assert!(Instant::now() < deadline, "{wanted} is not in {shown}");
        sleep(PAUSE);
    }
}

fn expect_setting(connection: &mut Connection, value: &str) {
    let line = format!("CONFIG GET {NAME}");
    run(connection, &line, &array(&[NAME, value]));
}

#[test]
fn the_setting_can_be_read_and_changed() {
    let server = start_server();
    let mut connection = server.connect("");
    expect_setting(&mut connection, "1");
    for value in ["0", "2147483647", "1"] {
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
    let file = format!("hotkeep-replicas-left-{}", free_port().unwrap());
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
fn a_replica_moves_when_enough_stay() {
    let mut servers = start_cluster_with_replicas(3, &[0, 0, 1]);
    let mut connections: Vec<_> = servers[..5]
        .iter()
        .map(|server| server.connect(""))
        .collect();
    for connection in &mut connections {
        run(connection, &format!("CONFIG SET {NAME} 2"), OK);
    }
    run(&mut connections[1], "SET c 1", b"+OK\r\n");
    let ids = connections.iter_mut();
    let ids: Vec<_> = ids
        .map(|connection| ask(connection, "CLUSTER MYID").split_off("$40 ".len()))
        .collect();
    let line = format!("CLUSTER REPLICAS {}", ids[1]);
    let alone = &mut connections[1];
    sleep(Duration::from_secs(2));
    drop(servers.pop());
    wait_for(alone, &line, "slave,fail ");
    sleep(Duration::from_secs(7));
    let shown = ask(alone, &line);
    assert!(shown.starts_with("*1 "), "{shown}");
    for connection in &mut connections {
        run(connection, &format!("CONFIG SET {NAME} 1"), OK);
    }
    wait_for(&mut connections[1], &line, (&ids[3]).min(&ids[4]));
    let line = format!("CLUSTER REPLICAS {}", ids[0]);
    wait_for(&mut connections[0], &line, "*1 ");
    let line = format!("CLUSTER REPLICAS {}", ids[2]);
    run(&mut connections[2], &line, b"*0\r\n");
    let moved = 3 + usize::from(ids[4] < ids[3]);
    wait_for(
        &mut connections[moved],
        "INFO replication",
        "master_link_status:up",
    );
    run(&mut connections[moved], "READONLY", OK);
    wait_for(&mut connections[moved], "GET c", "$1 1");
}
