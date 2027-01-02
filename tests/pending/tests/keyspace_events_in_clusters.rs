use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_cluster_with_replicas};

const PATIENCE: Duration = Duration::from_secs(10);
const SLOT: usize = 609;
const SETTING: &str = "CONFIG SET notify-keyspace-events EA";

struct Listener {
    client: Connection,
    heard: Connection,
    fence: String,
}

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly_within(1, PATIENCE));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn receive_words(connection: &mut Connection) -> Vec<String> {
    let count = receive_line(connection)[1..].parse().unwrap();
    let word = |_| {
        receive_line(connection);
        receive_line(connection)
    };
    (0..count).map(word).collect()
}

impl Listener {
    fn new(server: &OwnServer) -> Listener {
        let [mut client, mut heard] = ["client: ", "listener: "].map(|name| server.connect(name));
        run(&mut client, SETTING, OK);
        let fence = format!("fence:{}", server.port());
        heard.send(&request(&[
            b"PSUBSCRIBE",
            b"__keyevent@*",
            fence.as_bytes(),
        ]));
        for _ in 0..2 {
            for _ in 0..6 {
                receive_line(&mut heard);
            }
        }
        Listener {
            client,
            heard,
            fence,
        }
    }

    fn told(&mut self) -> Vec<String> {
        self.client
            .send(&request(&[b"PUBLISH", self.fence.as_bytes(), b"end"]));
        receive_line(&mut self.client);
        let mut told = Vec::new();
        loop {
            let words = receive_words(&mut self.heard);
            if words[2] == self.fence {
                return told;
            }
            let (_, event) = words[2].split_once(':').unwrap();
            told.push(format!("{event} {}", words[3]));
        }
    }

    fn run(&mut self, line: &str) {
        run(&mut self.client, line, OK);
    }

    fn ask_id(&mut self) -> String {
        self.client.send(&request(&[b"CLUSTER", b"MYID"]));
        receive_line(&mut self.client);
        receive_line(&mut self.client)
    }
}

fn start(primaries: usize, followed: &[usize]) -> (Vec<OwnServer>, Vec<Listener>) {
    let servers = start_cluster_with_replicas(primaries, followed);
    let listeners = servers.iter().map(Listener::new).collect();
    (servers, listeners)
}

#[test]
fn each_server_tells_only_about_its_own_keys() {
    let (_servers, mut listeners) = start(2, &[]);
    listeners[0].run("SET {aga}1 value");
    listeners[1].run("SET foo value");
    assert_eq!(listeners[0].told(), ["set {aga}1"]);
    assert_eq!(listeners[1].told(), ["set foo"]);
}

#[test]
fn a_key_that_moves_is_deleted_here_and_restored_there() {
    let (servers, mut listeners) = start(2, &[]);
    listeners[0].run("SET {aga}1 value");
    let ids = [0, 1].map(|number| listeners[number].ask_id());
    listeners[1].run(&format!("CLUSTER SETSLOT {SLOT} IMPORTING {}", ids[0]));
    listeners[0].run(&format!("CLUSTER SETSLOT {SLOT} MIGRATING {}", ids[1]));
    let port = servers[1].port();
    listeners[0].run(&format!("MIGRATE 127.0.0.1 {port} {{aga}}1 0 5000"));
    for number in [1, 0] {
        listeners[number].run(&format!("CLUSTER SETSLOT {SLOT} NODE {}", ids[1]));
    }
    assert_eq!(listeners[0].told(), ["set {aga}1", "del {aga}1"]);
    assert_eq!(listeners[1].told(), ["restore {aga}1"]);
    listeners[1].run("SET {aga}1 other");
    assert_eq!(listeners[1].told(), ["set {aga}1"]);
    assert!(listeners[0].told().is_empty());
}

#[test]
fn a_replica_tells_about_the_keys_of_its_primary() {
    let (_servers, mut listeners) = start(2, &[1]);
    listeners[0].run("SET {aga}1 value");
    listeners[1].run("SET foo value");
    listeners[1].run("SET foo value PX 50");
    let deadline = Instant::now() + PATIENCE;
    let mut told = Vec::new();
    while !told.contains(&"expired foo".into()) {
        assert!(Instant::now() < deadline, "the key does not end: {told:?}");
        told.extend(listeners[1].told());
    }
    assert_eq!(told, ["set foo", "set foo", "expire foo", "expired foo"]);
    listeners[1].run("SET foo last");
    run(&mut listeners[1].client, "WAIT 1 0", b":1\r\n");
    let told = listeners[2].told();
    assert_eq!(
        told,
        ["set foo", "set foo", "expire foo", "del foo", "set foo"]
    );
    assert_eq!(listeners[0].told(), ["set {aga}1"]);
}
