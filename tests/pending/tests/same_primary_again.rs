use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const ALREADY: &[u8] = b"+OK Already connected to specified master\r\n";

fn ask(connection: &mut Connection, words: &[&[u8]]) -> String {
    connection.send(&request(words));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap()
}

fn wait_until_linked(replica: &mut Connection) {
    let deadline = Instant::now() + PATIENCE;
    while !ask(replica, &[b"INFO", b"replication"]).contains("master_link_status:up") {
        assert!(Instant::now() < deadline, "the replica has no link");
        sleep(PAUSE);
    }
}

fn find_link(primary: &mut Connection) -> String {
    let links = ask(primary, &[b"CLIENT", b"LIST", b"TYPE", b"replica"]);
    assert_eq!(links.trim_end().lines().count(), 1, "{links}");
    links.split(' ').next().unwrap().into()
}

#[test]
fn the_link_to_the_same_primary_is_kept() {
    let servers = [start_server(), start_server()];
    let [mut primary, mut replica] = [0, 1].map(|number| servers[number].connect("server: "));
    let port = servers[0].port();
    run(&mut replica, &format!("REPLICAOF localhost {port}"), OK);
    wait_until_linked(&mut replica);
    let link = find_link(&mut primary);
    for line in ["REPLICAOF localhost", "SLAVEOF LocalHost"] {
        run(&mut replica, &format!("{line} {port}"), ALREADY);
    }
    run(&mut primary, "SET key value", OK);
    primary.send(&request(&[b"WAIT", b"1", b"0"]));
    primary.expect_reply_within(b":1\r\n", PATIENCE);
    assert_eq!(find_link(&mut primary), link);
    run(&mut replica, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
    run(&mut replica, "REPLICAOF NO ONE", OK);
    run(&mut replica, "REPLICAOF NO ONE", OK);
}
