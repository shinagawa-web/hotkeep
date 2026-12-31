use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(15);
const PAUSE: Duration = Duration::from_millis(20);
const NODE_TIMEOUT: &str = "20000";
const RANGES: [&str; 3] = ["0 5460", "5461 10922", "10923 16383"];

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

fn wait_until(what: &str, mut is_met: impl FnMut() -> bool) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while !is_met() {
        assert!(Instant::now() < deadline, "{what} takes too long");
        sleep(PAUSE);
    }
}

fn start() -> (Vec<OwnServer>, Vec<Connection>) {
    let arguments = [
        "--cluster-enabled",
        "yes",
        "--cluster-node-timeout",
        NODE_TIMEOUT,
    ];
    let servers: Vec<_> = (0..4).map(|_| start_server_with(&arguments, &[])).collect();
    let numbered = servers.iter().enumerate();
    let mut connections: Vec<_> = numbered
        .map(|(number, server)| server.connect(&format!("{number}: ")))
        .collect();
    for (number, range) in RANGES.iter().enumerate() {
        let connection = &mut connections[number];
        run(connection, &format!("CLUSTER ADDSLOTSRANGE {range}"), OK);
        let epoch = format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1);
        run(connection, &epoch, OK);
    }
    for server in &servers[1..] {
        let meet = format!("CLUSTER MEET 127.0.0.1 {}", server.port());
        run(&mut connections[0], &meet, OK);
    }
    (servers, connections)
}

fn is_joined(connection: &mut Connection) -> bool {
    let nodes = ask(connection, "CLUSTER NODES");
    let is_ok = ask(connection, "CLUSTER INFO").contains("cluster_state:ok");
    is_ok && nodes.lines().count() == 4 && !nodes.contains("handshake")
}

#[test]
fn a_replica_takes_the_slots_of_a_primary_with_a_new_name() {
    let (_servers, mut connections) = start();
    wait_until("the meeting", || connections.iter_mut().all(is_joined));
    let id = ask(&mut connections[0], "CLUSTER MYID");
    run(&mut connections[3], &format!("CLUSTER REPLICATE {id}"), OK);
    wait_until("the copy", || {
        let link = "master_link_status:up";
        ask(&mut connections[3], "INFO replication").contains(link)
    });
    let replica = ask(&mut connections[3], "CLUSTER MYID");
    let follows = format!("slave {id}");
    wait_until("the news of the replica", || {
        let mut others = connections[..3].iter_mut();
        others.all(|other| ask(other, "CLUSTER NODES").contains(&follows))
    });
    run(&mut connections[0], "CLUSTER RESET HARD", OK);
    let is_owner = |line: &str| line.starts_with(&replica) && line.ends_with(" 0-5460");
    for connection in &mut connections[1..] {
        wait_until("the takeover", || {
            ask(connection, "CLUSTER NODES").lines().any(is_owner)
        });
    }
}
