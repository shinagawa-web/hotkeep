use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, free_port, request, run, start_cluster, start_cluster_with_replicas,
    start_server_with,
};

const LONGEST_WAIT: Duration = Duration::from_secs(25);
const PAUSE: Duration = Duration::from_millis(10);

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

fn meet_and_follow(connection: &mut Connection, port: u16, bus_port: u16) -> String {
    let line = format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}");
    run(connection, &line, OK);
    let nodes = ask(connection, "CLUSTER NODES");
    let mut lines = nodes.lines();
    let met = lines.find(|line| line.contains(" handshake "));
    let words: Vec<_> = met.expect("no meeting is shown").split(' ').collect();
    assert_eq!(words[1], format!("127.0.0.1:{port}@{bus_port}"));
    assert_eq!(words[2..7], ["handshake", "-", "0", "0", "0"]);
    run(connection, &format!("CLUSTER REPLICATE {}", words[0]), OK);
    words[0].into()
}

fn find_followed(connection: &mut Connection) -> String {
    let nodes = ask(connection, "CLUSTER NODES");
    let mut lines = nodes.lines();
    let me = lines.find(|line| line.contains("myself,slave")).unwrap();
    me.split(' ').nth(3).unwrap().into()
}

fn wait_until_follows(connection: &mut Connection, id: &str) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while find_followed(connection) != id {
        assert!(Instant::now() < deadline, "{id} is not followed");
        sleep(PAUSE);
    }
}

#[test]
fn a_replica_of_a_meeting_that_fails_shows_no_primary() {
    let servers = start_cluster_with_replicas(1, &[0]);
    let [mut primary, mut replica] =
        [0, 1].map(|number| servers[number].connect(&format!("{number}: ")));
    run(&mut primary, "SET key value", OK);
    run(&mut primary, "WAIT 1 0", b":1\r\n");
    let [port, bus_port] = [(); 2].map(|()| free_port().unwrap());
    let met = meet_and_follow(&mut replica, port, bus_port);
    assert_eq!(find_followed(&mut replica), met);
    wait_until_follows(&mut replica, "-");
    assert!(!ask(&mut replica, "CLUSTER NODES").contains("handshake"));
    let id = ask(&mut primary, "CLUSTER MYID");
    run(&mut replica, &format!("CLUSTER REPLICATE {id}"), OK);
    wait_until_follows(&mut replica, &id);
}

#[test]
fn a_primary_with_slots_does_not_follow_a_meeting() {
    let servers = start_cluster(1);
    let mut primary = servers[0].connect("0: ");
    let port = free_port().unwrap();
    run(&mut primary, &format!("CLUSTER MEET 127.0.0.1 {port}"), OK);
    let nodes = ask(&mut primary, "CLUSTER NODES");
    let met = nodes.lines().find(|line| line.contains(" handshake "));
    let id = met.expect("no meeting is shown").split(' ').next().unwrap();
    let error = b"-ERR To set a master the node must be empty and without assigned slots.\r\n";
    run(&mut primary, &format!("CLUSTER REPLICATE {id}"), error);
}

#[test]
fn a_meeting_that_is_followed_becomes_the_primary() {
    let servers = start_cluster(1);
    let mut primary = servers[0].connect("0: ");
    let bus_port = free_port().unwrap().to_string();
    let arguments = ["--cluster-enabled", "yes", "--cluster-port", &bus_port];
    let new = start_server_with(&arguments, &[]);
    let mut replica = new.connect("new: ");
    let nodes = ask(&mut primary, "CLUSTER NODES");
    let (_, place) = nodes.split_once('@').unwrap();
    let port = place.split([' ', ',']).next().unwrap().parse().unwrap();
    servers[0].pause();
    meet_and_follow(&mut replica, servers[0].port(), port);
    servers[0].go_on();
    let id = ask(&mut primary, "CLUSTER MYID");
    wait_until_follows(&mut replica, &id);
    run(&mut primary, "SET key value", OK);
    primary.send(&request(&[b"WAIT", b"1", b"0"]));
    primary.expect_reply_within(b":1\r\n", LONGEST_WAIT);
}
