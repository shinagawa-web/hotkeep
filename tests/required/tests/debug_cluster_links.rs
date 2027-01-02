use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, free_port, request, run, start_server_with};

const LIMIT: Duration = Duration::from_secs(15);
const PAUSE: Duration = Duration::from_millis(20);
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";

fn start(time: &str) -> (OwnServer, u16) {
    let port = free_port().unwrap();
    let bus_port = port.to_string();
    let mut arguments = vec!["--cluster-enabled", "yes", "--cluster-port", &bus_port];
    arguments.extend(["--cluster-node-timeout", time]);
    arguments.extend(["--enable-debug-command", "yes"]);
    (start_server_with(&arguments, &[]), port)
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let end = b"the end of the reply";
    let echo = bulk(end);
    connection.send(&[request(&words), request(&[b"ECHO", end])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(&echo) {
        reply.extend(connection.receive_exactly(1));
    }
    reply.truncate(reply.len() - echo.len());
    String::from_utf8(reply).unwrap()
}

fn wait_until(what: &str, mut is_so: impl FnMut() -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !is_so() {
        assert!(Instant::now() < deadline, "never: {what}");
        sleep(PAUSE);
    }
}

fn count(connection: &mut Connection, name: &str) -> u64 {
    let info = ask(connection, "CLUSTER INFO");
    let start = format!("cluster_stats_messages_{name}:");
    let value = info.lines().find_map(|line| line.strip_prefix(&start));
    value.map_or(0, |value| value.parse().unwrap())
}

fn is_ok(connection: &mut Connection) -> bool {
    ask(connection, "CLUSTER INFO").contains("cluster_state:ok")
}

fn id_of(connection: &mut Connection) -> String {
    let reply = ask(connection, "CLUSTER MYID");
    reply.lines().nth(1).unwrap().into()
}

struct Pair {
    servers: [(OwnServer, u16); 2],
    connections: [Connection; 2],
}

fn start_pair(time: &str) -> Pair {
    let servers = [start(time), start(time)];
    let mut connections = [0, 1].map(|at: usize| servers[at].0.connect(&format!("{at}: ")));
    run(&mut connections[0], "CLUSTER ADDSLOTSRANGE 0 8191", OK);
    run(&mut connections[1], "CLUSTER ADDSLOTSRANGE 8192 16383", OK);
    run(&mut connections[1], "CLUSTER SET-CONFIG-EPOCH 1", OK);
    Pair {
        servers,
        connections,
    }
}

impl Pair {
    fn meet(&mut self) {
        let (server, bus_port) = &self.servers[0];
        let line = format!("CLUSTER MEET 127.0.0.1 {} {bus_port}", server.port());
        run(&mut self.connections[1], &line, OK);
    }

    fn wait_for_links(&mut self) {
        for connection in &mut self.connections {
            wait_until("the cluster is up", || is_ok(connection));
            wait_until("both links are open", || {
                let links = links(connection);
                links.len() == 2 && links[0].0 != links[1].0
            });
        }
    }
}

fn links(connection: &mut Connection) -> Vec<(String, u64)> {
    let reply = ask(connection, "CLUSTER LINKS");
    let lines: Vec<_> = reply.lines().collect();
    let after = |name: &str, steps: usize| {
        let found = lines.iter().enumerate();
        let found = found.filter(move |(_, line)| ***line == *name);
        let found = found.map(|(at, _)| lines[at + steps].to_string());
        found.collect::<Vec<_>>()
    };
    let times = after("create-time", 1);
    let times = times.iter().map(|time| time[1..].parse().unwrap());
    after("direction", 2).into_iter().zip(times).collect()
}

fn time_of(connection: &mut Connection, direction: &str) -> u64 {
    let links = links(connection);
    let link = links.iter().find(|link| link.0 == direction);
    link.map_or(0, |link| link.1)
}

#[test]
fn a_server_that_drops_every_answer_meets_again_and_again() {
    let mut pair = start_pair("5000");
    let [_, second] = &mut pair.connections;
    run(second, "DEBUG DROP-CLUSTER-PACKET-FILTER 1", OK);
    run(second, "DEBUG CLOSE-CLUSTER-LINK-ON-PACKET-DROP 1", OK);
    pair.meet();
    let [first, second] = &mut pair.connections;
    wait_until("some meetings", || {
        count(first, "meet_received") > 1 && is_ok(first)
    });
    wait_until("the other is not linked", || {
        let nodes = ask(second, "CLUSTER NODES");
        assert!(nodes.contains(" handshake "), "{nodes}");
        nodes.contains(" disconnected") && nodes.matches(" connected").count() == 1
    });
    assert!(!is_ok(second));
    assert!(count(second, "pong_received") > 0);
    let id = id_of(second);
    run(first, &format!("DEBUG CLUSTERLINK KILL ALL {id}"), OK);
    run(second, "DEBUG DROP-CLUSTER-PACKET-FILTER -1", OK);
    run(second, "DEBUG CLOSE-CLUSTER-LINK-ON-PACKET-DROP 0", OK);
    pair.wait_for_links();
    let [first, second] = &mut pair.connections;
    wait_until("every meeting arrives", || {
        count(second, "meet_sent") == count(first, "meet_received")
    });
}

#[test]
fn a_link_that_is_killed_opens_again() {
    let mut pair = start_pair("5000");
    pair.meet();
    pair.wait_for_links();
    let id = id_of(&mut pair.connections[1]);
    let first = &mut pair.connections[0];
    for (word, direction, other) in [("TO", "to", "from"), ("from", "from", "to")] {
        let before = [direction, other].map(|direction| time_of(first, direction));
        sleep(PAUSE);
        run(first, &format!("DEBUG CLUSTERLINK KILL {word} {id}"), OK);
        wait_until("a new link", || time_of(first, direction) > before[0]);
        assert_eq!(time_of(first, other), before[1]);
    }
    let before = ["to", "from"].map(|direction| time_of(first, direction));
    sleep(PAUSE);
    run(first, &format!("DEBUG CLUSTERLINK KILL all {id}"), OK);
    wait_until("two new links", || {
        time_of(first, "to") > before[0] && time_of(first, "from") > before[1]
    });
}

#[test]
fn a_server_that_drops_everything_loses_the_others() {
    let mut pair = start_pair("1000");
    pair.meet();
    pair.wait_for_links();
    let first = &mut pair.connections[0];
    run(first, "DEBUG DROP-CLUSTER-PACKET-FILTER -2", OK);
    wait_until("the other is lost", || {
        ask(first, "CLUSTER NODES").contains("fail")
    });
    run(first, "DEBUG DROP-CLUSTER-PACKET-FILTER -1", OK);
    wait_until("the other is back", || {
        !ask(first, "CLUSTER NODES").contains("fail")
    });
}

#[test]
fn published_messages_are_dropped_and_counted() {
    let mut pair = start_pair("5000");
    pair.meet();
    pair.wait_for_links();
    let mut subscriber = pair.servers[1].0.connect("subscriber: ");
    let reply = b"*3\r\n$9\r\nsubscribe\r\n$4\r\nnews\r\n:1\r\n";
    run(&mut subscriber, "SUBSCRIBE news", reply);
    let [first, second] = &mut pair.connections;
    run(second, "DEBUG DROP-CLUSTER-PACKET-FILTER 4", OK);
    run(first, "PUBLISH news one", b":0\r\n");
    wait_until("the message is counted", || {
        count(first, "publish_sent") == 1 && count(second, "publish_received") == 1
    });
    run(second, "DEBUG DROP-CLUSTER-PACKET-FILTER 10", OK);
    run(first, "PUBLISH news two", b":0\r\n");
    subscriber.expect_reply(b"*3\r\n$7\r\nmessage\r\n$4\r\nnews\r\n$3\r\ntwo\r\n");
    assert_eq!(count(second, "publish_received"), 2);
}

#[test]
fn messages_of_a_shard_have_a_kind_of_their_own() {
    let servers = [start("5000"), start("5000")];
    let [mut first, mut second] = [0, 1].map(|at: usize| servers[at].0.connect(""));
    run(&mut first, "CLUSTER ADDSLOTSRANGE 0 16383", OK);
    let (port, bus_port) = (servers[0].0.port(), servers[0].1);
    let line = format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}");
    run(&mut second, &line, OK);
    wait_until("the cluster is up", || is_ok(&mut second));
    let line = format!("CLUSTER REPLICATE {}", id_of(&mut first));
    run(&mut second, &line, OK);
    wait_until("the replica is known", || {
        ask(&mut first, "CLUSTER NODES").contains(" slave ")
    });
    run(&mut second, "DEBUG DROP-CLUSTER-PACKET-FILTER 10", OK);
    run(&mut second, "DEBUG CLOSE-CLUSTER-LINK-ON-PACKET-DROP 1", OK);
    run(&mut first, "SPUBLISH news one", b":0\r\n");
    wait_until("the message is counted", || {
        count(&mut first, "publishshard_sent") == 1
            && count(&mut second, "publishshard_received") == 1
    });
}

#[test]
fn the_counts_start_again() {
    let mut pair = start_pair("5000");
    let info = ask(&mut pair.connections[0], "CLUSTER INFO");
    assert!(
        info.contains("\r\ncluster_stats_messages_sent:0\r\n"),
        "{info}"
    );
    assert!(!info.contains("_ping_"), "{info}");
    pair.meet();
    pair.wait_for_links();
    let first = &mut pair.connections[0];
    for name in ["sent", "received"] {
        wait_until("many messages", || count(first, name) > 5);
    }
    first.send(&[request(&[b"CONFIG", b"RESETSTAT"]), request(&[b"PING"])].concat());
    first.expect_reply(b"+OK\r\n+PONG\r\n");
    assert!(count(first, "sent") < 5);
    assert!(count(first, "received") < 5);
}

#[test]
fn wrong_words_are_refused() {
    let (server, _) = start("5000");
    let mut connection = server.connect("");
    let id = id_of(&mut connection);
    let line = "DEBUG DROP-CLUSTER-PACKET-FILTER one";
    run(&mut connection, line, NOT_A_NUMBER);
    let line = "DEBUG CLUSTERLINK KILL ALL nobody";
    run(&mut connection, line, b"-ERR Unknown node nobody\r\n");
    let line = format!("DEBUG CLUSTERLINK KILL ALL {id}");
    let error = b"-ERR Cannot free cluster link(s) to myself\r\n";
    run(&mut connection, &line, error);
    let mut pair = start_pair("5000");
    pair.meet();
    pair.wait_for_links();
    let id = id_of(&mut pair.connections[1]);
    let line = format!("DEBUG CLUSTERLINK KILL across {id}");
    let error = b"-ERR Unknown direction across\r\n";
    run(&mut pair.connections[0], &line, error);
}

#[test]
fn a_server_alone_has_no_links_to_kill() {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let mut connection = server.connect("");
    run(&mut connection, "DEBUG DROP-CLUSTER-PACKET-FILTER 1", OK);
    let line = "DEBUG CLOSE-CLUSTER-LINK-ON-PACKET-DROP 1";
    run(&mut connection, line, OK);
    let error = b"-ERR Debug option only available for cluster mode enabled setup!\r\n";
    run(&mut connection, "DEBUG CLUSTERLINK KILL ALL nobody", error);
}
