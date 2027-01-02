use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, free_port, request, run, start_server_with};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const REFUSED: &[u8] = b"-ERR max number of clients + cluster connections reached\r\n";

fn start_member() -> (OwnServer, u16) {
    let cluster_port = free_port().unwrap();
    let port = cluster_port.to_string();
    let arguments = [
        "--cluster-enabled",
        "yes",
        "--cluster-config-file",
        "cluster.conf",
        "--cluster-port",
        &port,
    ];
    (start_server_with(&arguments, &[]), cluster_port)
}

fn read_nodes(connection: &mut Connection) -> String {
    connection.send(&request(&[b"CLUSTER", b"NODES"]));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn wait_for_two_servers(connection: &mut Connection) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let text = read_nodes(connection);
        if text.lines().count() == 2 && !text.contains("handshake") {
            return;
        }
        assert!(Instant::now() < deadline, "{text}");
        sleep(PAUSE);
    }
}

#[test]
fn a_server_without_a_free_place_still_joins_a_cluster() {
    let (full, cluster_port) = start_member();
    let (other, _) = start_member();
    let mut inside = full.connect("inside: ");
    let mut joining = other.connect("joining: ");
    run(&mut inside, "CONFIG SET maxclients 1", OK);
    full.connect("refused: ").expect_reply(REFUSED);

    let port = full.port();
    let meet = format!("CLUSTER MEET 127.0.0.1 {port} {cluster_port}");
    run(&mut joining, &meet, OK);
    wait_for_two_servers(&mut joining);
    wait_for_two_servers(&mut inside);
    full.connect("refused: ").expect_reply(REFUSED);
}
