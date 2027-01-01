use std::net::{Ipv4Addr, TcpListener};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, OwnServer, free_port, request, run, start_cluster, start_server_with,
};

const LONGEST_MEETING: Duration = Duration::from_secs(12);
const PAUSE: Duration = Duration::from_millis(10);
const LOOKS: usize = 50;

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&length[1..]).unwrap().trim_end();
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap().trim_end().into()
}

fn start_alone() -> OwnServer {
    let bus_port = free_port().unwrap().to_string();
    let mut arguments = vec!["--cluster-enabled", "yes", "--cluster-port", &bus_port];
    arguments.extend(["--cluster-node-timeout", "3000"]);
    start_server_with(&arguments, &[])
}

fn meet_silent(connection: &mut Connection) -> (TcpListener, u16, String) {
    let silent = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = silent.local_addr().unwrap().port();
    let line = format!("CLUSTER MEET 127.0.0.1 {port} {port}");
    run(connection, &line, OK);
    let nodes = ask(connection, "CLUSTER NODES");
    let met = nodes.lines().find(|line| line.contains(" handshake "));
    let id = met.expect("no meeting is shown").split(' ').next().unwrap();
    (silent, port, id.into())
}

fn wait_for_end(connection: &mut Connection, port: u16) {
    let met = format!(" 127.0.0.1:{port}@");
    let is_met = |line: &str| line.contains(&met) && line.contains(" handshake ");
    let deadline = Instant::now() + LONGEST_MEETING;
    while ask(connection, "CLUSTER NODES").lines().any(is_met) {
        assert!(Instant::now() < deadline, "the meeting never ends");
        sleep(PAUSE);
    }
}

fn expect_known(connection: &mut Connection, count: usize) {
    let text = ask(connection, "CLUSTER INFO");
    let line = format!("cluster_known_nodes:{count}");
    assert!(text.lines().any(|shown| shown == line), "{text}");
}

#[test]
fn a_meeting_is_a_known_node_until_it_ends() {
    let server = start_alone();
    let mut connection = server.connect("");
    expect_known(&mut connection, 1);
    let (_silent, port, _) = meet_silent(&mut connection);
    expect_known(&mut connection, 2);
    wait_for_end(&mut connection, port);
    expect_known(&mut connection, 1);
}

#[test]
fn a_meeting_has_no_failure_reports_until_it_ends() {
    let server = start_alone();
    let mut connection = server.connect("");
    let (_silent, port, id) = meet_silent(&mut connection);
    let line = format!("CLUSTER COUNT-FAILURE-REPORTS {id}");
    run(&mut connection, &line, b":0\r\n");
    wait_for_end(&mut connection, port);
    let error = format!("-ERR Unknown node {id}\r\n");
    run(&mut connection, &line, error.as_bytes());
}

#[test]
fn a_server_that_others_told_of_is_not_shown_as_a_meeting() {
    let servers = start_cluster(2);
    let nodes = ask(&mut servers[0].connect("0: "), "CLUSTER NODES");
    let me = nodes.lines().find(|line| line.contains("myself")).unwrap();
    let (_, place) = me.split_once('@').unwrap();
    let bus_port = place.split([' ', ',']).next().unwrap();
    let new = start_alone();
    let mut connection = new.connect("new: ");
    servers[1].pause();
    let port = servers[0].port();
    let line = format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}");
    run(&mut connection, &line, OK);
    wait_for_end(&mut connection, port);
    for _ in 0..LOOKS {
        let nodes = ask(&mut connection, "CLUSTER NODES");
        assert!(!nodes.contains(" handshake "), "{nodes}");
        sleep(PAUSE);
    }
    servers[1].go_on();
    let deadline = Instant::now() + LONGEST_MEETING;
    while !ask(&mut connection, "CLUSTER INFO").contains("cluster_known_nodes:3") {
        assert!(Instant::now() < deadline, "the third server stays unknown");
        sleep(PAUSE);
    }
}
