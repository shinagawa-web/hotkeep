use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const LONGEST_STOP: Duration = Duration::from_secs(6);
const PAUSE: Duration = Duration::from_millis(20);
const SOME_BEATS: Duration = Duration::from_millis(500);
const PAIRS: usize = 4;

struct Member {
    server: OwnServer,
    connection: Connection,
    cluster_port: u16,
    id: String,
}

fn start_member() -> Member {
    let cluster_port = free_port().unwrap();
    let arguments = [
        "--cluster-enabled",
        "yes",
        "--cluster-config-file",
        "cluster.conf",
        "--cluster-node-timeout",
        "1500",
        "--cluster-port",
        &cluster_port.to_string(),
    ];
    let server = start_server_with(&arguments, &[]);
    let mut connection = server.connect("");
    let id = ask(&mut connection, "CLUSTER MYID");
    Member {
        server,
        connection,
        cluster_port,
        id,
    }
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut first = Vec::new();
    while !first.ends_with(b"\r\n") {
        first.extend(connection.receive_exactly(1));
    }
    let first = String::from_utf8(first).unwrap();
    let Some(length) = first.strip_prefix('$') else {
        return first;
    };
    let length: usize = length.trim_end().parse().unwrap();
    let text = connection.receive_exactly(length + 2);
    String::from_utf8(text[..length].to_vec()).unwrap()
}

impl Member {
    fn knows(&mut self, other: &Member) -> bool {
        let nodes = ask(&mut self.connection, "CLUSTER NODES");
        nodes.lines().any(|line| line.starts_with(&other.id))
    }

    fn stop_when_it_knows(&mut self, other: &Member) {
        let (port, cluster_port) = (other.server.port(), other.cluster_port);
        let meet = format!("CLUSTER MEET 127.0.0.1 {port} {cluster_port}");
        assert_eq!(ask(&mut self.connection, &meet), "+OK\r\n");
        let start = Instant::now();
        while !self.knows(other) {
            assert!(start.elapsed() < LONGEST_WAIT, "the servers do not meet");
        }
        self.server.pause();
    }
}

fn stop_while_it_joins() {
    let [mut first, mut second] = [(); 2].map(|()| start_member());
    second.stop_when_it_knows(&first);
    let start = Instant::now();
    while first.knows(&second) && start.elapsed() < LONGEST_STOP {
        sleep(PAUSE);
    }
    sleep(SOME_BEATS);
    second.server.go_on();
    let start = Instant::now();
    while !first.knows(&second) || !second.knows(&first) {
        assert!(start.elapsed() < LONGEST_WAIT, "the server is not back");
        sleep(PAUSE);
    }
}

#[test]
fn a_server_stopped_while_it_joins_is_known_again_when_it_goes_on() {
    scope(|scope| {
        for _ in 0..PAIRS {
            scope.spawn(stop_while_it_joins);
        }
    });
}
