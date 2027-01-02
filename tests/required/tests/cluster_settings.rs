use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, free_port, request, run, start_cluster};
use support::{start_server, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(10);
const LONGER_THAN_BEFORE: Duration = Duration::from_secs(3);
const PAUSE: Duration = Duration::from_millis(10);
const LOOKS: usize = 50;
const DOWN: &[u8] = b"-CLUSTERDOWN The cluster is down\r\n";
const SWITCHES: [&str; 2] = [
    "cluster-require-full-coverage",
    "cluster-allow-replica-migration",
];

fn start_alone(arguments: &[&str]) -> OwnServer {
    let port = free_port().unwrap().to_string();
    let start = ["--cluster-enabled", "yes", "--cluster-port", &port];
    start_server_with(&[&start, arguments].concat(), &[])
}

fn expect_setting(connection: &mut Connection, name: &str, value: &str) {
    let (length, size) = (name.len(), value.len());
    let reply = format!("*2\r\n${length}\r\n{name}\r\n${size}\r\n{value}\r\n");
    run(connection, &format!("CONFIG GET {name}"), reply.as_bytes());
}

fn expect_refused(connection: &mut Connection, name: &str, value: &str, reason: &str) {
    let start = "-ERR CONFIG SET failed (possibly related to argument";
    let error = format!("{start} '{name}') - {reason}\r\n");
    let line = format!("CONFIG SET {name} {value}");
    run(connection, &line, error.as_bytes());
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&length[1..]).unwrap().trim_end();
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap()
}

fn wait_for(connection: &mut Connection, line: &str, wanted: &str) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while !ask(connection, line).contains(wanted) {
        assert!(Instant::now() < deadline, "{line} never shows {wanted}");
        sleep(PAUSE);
    }
}

#[test]
fn settings_can_be_read_and_changed() {
    let (alone, member) = (start_server(), start_alone(&[]));
    for server in [alone, member] {
        let mut connection = server.connect("");
        let name = "cluster-node-timeout";
        expect_setting(&mut connection, name, "15000");
        for value in ["3000", "0", "9223372036854775807"] {
            run(&mut connection, &format!("CONFIG SET {name} {value}"), OK);
            expect_setting(&mut connection, name, value);
        }
        for name in SWITCHES {
            expect_setting(&mut connection, name, "yes");
            for (value, shown) in [("no", "no"), ("YES", "yes"), ("No", "no")] {
                run(&mut connection, &format!("CONFIG SET {name} {value}"), OK);
                expect_setting(&mut connection, name, shown);
            }
        }
    }
}

#[test]
fn other_values_are_refused() {
    let server = start_server();
    let mut connection = server.connect("");
    let name = "cluster-node-timeout";
    let reason = "argument must be between 0 and 9223372036854775807 inclusive";
    expect_refused(&mut connection, name, "-1", reason);
    for value in ["soon", "1.5", "9223372036854775808"] {
        let reason = "argument couldn't be parsed into an integer";
        expect_refused(&mut connection, name, value, reason);
    }
    for name in SWITCHES {
        for value in ["1", "true"] {
            let reason = "argument must be 'yes' or 'no'";
            expect_refused(&mut connection, name, value, reason);
        }
        let line = format!("CONFIG SET {name} no cluster-node-timeout -1");
        let start = "-ERR CONFIG SET failed (possibly related to argument";
        let reason = "argument must be between 0 and 9223372036854775807 inclusive";
        let error = format!("{start} 'cluster-node-timeout') - {reason}\r\n");
        run(&mut connection, &line, error.as_bytes());
        expect_setting(&mut connection, name, "yes");
    }
}

#[test]
fn settings_show_the_arguments_of_the_start() {
    let arguments = [
        "--cluster-node-timeout",
        "1234",
        "--cluster-require-full-coverage",
        "no",
        "--cluster-allow-replica-migration",
        "no",
    ];
    let server = start_alone(&arguments);
    let mut connection = server.connect("");
    expect_setting(&mut connection, "cluster-node-timeout", "1234");
    for name in SWITCHES {
        expect_setting(&mut connection, name, "no");
    }
}

#[test]
fn keys_are_served_again_without_full_coverage() {
    let server = start_alone(&[]);
    let mut connection = server.connect("");
    run(&mut connection, "CLUSTER ADDSLOTS 12182", OK);
    run(&mut connection, "GET foo", DOWN);
    let name = "cluster-require-full-coverage";
    run(&mut connection, &format!("CONFIG SET {name} no"), OK);
    wait_for(&mut connection, "CLUSTER INFO", "cluster_state:ok");
    run(&mut connection, "GET foo", b"$-1\r\n");
    run(&mut connection, &format!("CONFIG SET {name} yes"), OK);
    wait_for(&mut connection, "CLUSTER INFO", "cluster_state:fail");
    run(&mut connection, "GET foo", DOWN);
}

#[test]
fn a_changed_timeout_finds_a_silent_server() {
    let servers = start_cluster(3);
    let mut connection = servers[0].connect("");
    for server in &servers {
        let line = "CONFIG SET cluster-node-timeout 9223372036854775807";
        run(&mut server.connect(""), line, OK);
    }
    servers[2].pause();
    let end = Instant::now() + LONGER_THAN_BEFORE;
    while Instant::now() < end {
        let nodes = ask(&mut connection, "CLUSTER NODES");
        assert!(!nodes.contains("fail"), "{nodes}");
        sleep(PAUSE);
    }
    for server in &servers[..2] {
        run(
            &mut server.connect(""),
            "CONFIG SET cluster-node-timeout 500",
            OK,
        );
    }
    wait_for(&mut connection, "CLUSTER NODES", "master,fail ");
    servers[2].go_on();
}

#[test]
fn a_server_without_slots_stays_a_primary_when_replicas_do_not_move() {
    let servers = [start_alone(&[]), start_alone(&[])];
    let [first, second] = &mut [0, 1].map(|at| servers[at].connect(""));
    let steps = [("0 0", "1"), ("1 16383", "2")];
    for (connection, (slots, epoch)) in [&mut *first, &mut *second].into_iter().zip(steps) {
        let line = "CONFIG SET cluster-allow-replica-migration no";
        run(connection, line, OK);
        run(connection, &format!("CLUSTER ADDSLOTSRANGE {slots}"), OK);
        let line = format!("CLUSTER SET-CONFIG-EPOCH {epoch}");
        run(connection, &line, OK);
    }
    let nodes = ask(second, "CLUSTER NODES");
    let (_, place) = nodes.split_once('@').unwrap();
    let bus_port = place.split([' ', ',']).next().unwrap();
    let port = servers[1].port();
    run(
        first,
        &format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}"),
        OK,
    );
    for connection in [&mut *first, &mut *second] {
        wait_for(connection, "CLUSTER INFO", "cluster_state:ok");
    }
    let id = ask(second, "CLUSTER MYID");
    let line = format!("CLUSTER SETSLOT 0 NODE {}", id.trim_end());
    run(second, &line, OK);
    run(first, &line, OK);
    for connection in [&mut *first, &mut *second] {
        wait_for(connection, "CLUSTER INFO", "cluster_size:1");
    }
    for _ in 0..LOOKS {
        for connection in [&mut *first, &mut *second] {
            let nodes = ask(connection, "CLUSTER NODES");
            assert!(!nodes.contains("slave"), "{nodes}");
        }
        sleep(PAUSE);
    }
}
