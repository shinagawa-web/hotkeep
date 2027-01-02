use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, bulk, free_port, request, run, start_server_with};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let end = b"the end of the reply";
    let echo = bulk(end);
    connection.send(&[request(&words), request(&[b"ECHO", end])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(&echo) {
        reply.extend(connection.receive_exactly(1));
    }
    String::from_utf8(reply).unwrap()
}

fn wait_for(connection: &mut Connection, line: &str, text: &str) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let reply = ask(connection, line);
        if reply.contains(text) {
            return;
        }
        assert!(Instant::now() < deadline, "{line}: {reply}");
        sleep(PAUSE);
    }
}

#[test]
fn servers_meet_and_follow_when_the_default_user_is_limited() {
    let bus_ports = [free_port().unwrap(), free_port().unwrap()];
    let servers = bus_ports.map(|port| {
        let port = port.to_string();
        let arguments = ["--cluster-enabled", "yes", "--cluster-port", &port];
        start_server_with(&arguments, &[("PASSWORD", "first")])
    });
    let mut connections = servers.each_ref().map(|server| {
        let mut connection = server.connect("server: ");
        for line in [
            "AUTH first",
            "ACL SETUSER admin on >second ~* &* +@all",
            "CONFIG SET masteruser admin masterauth second",
            "AUTH admin second",
            "ACL SETUSER default resetkeys resetchannels -@all +ping",
        ] {
            run(&mut connection, line, OK);
        }
        connection
    });
    let [first, second] = &mut connections;
    run(first, "CLUSTER ADDSLOTSRANGE 0 16383", OK);
    let port = servers[1].port();
    run(
        first,
        &format!("CLUSTER MEET 127.0.0.1 {port} {}", bus_ports[1]),
        OK,
    );
    for connection in [&mut *first, &mut *second] {
        wait_for(connection, "CLUSTER INFO", "cluster_known_nodes:2");
        wait_for(connection, "CLUSTER INFO", "cluster_state:ok");
    }
    let id = ask(first, "CLUSTER MYID");
    let id = id.split("\r\n").nth(1).unwrap();
    run(second, &format!("CLUSTER REPLICATE {id}"), OK);
    wait_for(second, "INFO replication", "master_link_status:up");
    run(first, "SET key value", OK);
    run(second, "READONLY", OK);
    wait_for(second, "GET key", "value");
}
