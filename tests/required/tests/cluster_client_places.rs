use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, array, free_port, request, run, start_cluster};
use support::{start_cluster_with_replicas, start_server, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(15);
const PAUSE: Duration = Duration::from_millis(10);
const PORT: &str = "cluster-announce-client-port";
const V4: &str = "cluster-announce-client-ipv4";
const V6: &str = "cluster-announce-client-ipv6";

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&[request(&words), request(&[b"PING"])].concat());
    let mut lines = Vec::new();
    while lines.last().is_none_or(|line| line != "+PONG") {
        lines.push(receive_line(connection));
    }
    lines.pop();
    lines.join(" ")
}

fn wait_for(connection: &mut Connection, line: &str, wanted: &str) {
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        let shown = ask(connection, line);
        if shown.contains(wanted) {
            return;
        }
        assert!(Instant::now() < deadline, "{wanted} is not in {shown}");
        sleep(PAUSE);
    }
}

fn set(connection: &mut Connection, pairs: &[(&str, &str)]) {
    let pairs = pairs.iter().flat_map(|(name, value)| [*name, *value]);
    let words: Vec<_> = ["CONFIG", "SET"].into_iter().chain(pairs).collect();
    connection.send(&array(&words));
    connection.expect_reply(OK);
}

fn expect_setting(connection: &mut Connection, name: &str, value: &str) {
    let line = format!("CONFIG GET {name}");
    run(connection, &line, &array(&[name, value]));
}

#[test]
fn settings_can_be_read_and_changed() {
    let server = start_server();
    let mut connection = server.connect("");
    for (name, first, values) in [
        (PORT, "0", &["1", "65535", "0"][..]),
        (V4, "", &["192.0.2.1", ""]),
        (V6, "", &["::1", "2001:DB8:0::1", "::ffff:1.2.3.4", ""]),
    ] {
        expect_setting(&mut connection, name, first);
        for value in values {
            set(&mut connection, &[(name, value)]);
            expect_setting(&mut connection, name, value);
        }
    }
}

#[test]
fn wrong_values_are_refused() {
    let server = start_server();
    let mut connection = server.connect("");
    let limits = "argument must be between 0 and 65535 inclusive";
    let no_number = "argument couldn't be parsed into an integer";
    for (name, values, reason) in [
        (PORT, &["-1", "65536"][..], limits),
        (PORT, &["x", ""], no_number),
        (
            V4,
            &["x", "::1", "1.2.3", "name.example"],
            "Invalid IPv4 address",
        ),
        (V6, &["x", "1.2.3.4"], "Invalid IPv6 address"),
    ] {
        for value in values {
            let start = "-ERR CONFIG SET failed (possibly related to argument";
            let error = format!("{start} '{name}') - {reason}\r\n");
            connection.send(&array(&["CONFIG", "SET", name, value]));
            connection.expect_reply(error.as_bytes());
        }
    }
}

#[test]
fn settings_are_described() {
    let server = start_server();
    let mut connection = server.connect("");
    for name in [V4, V6] {
        let shown = ask(&mut connection, &format!("CONFIG INFO {name}"));
        assert!(shown.ends_with("$4 type $6 string $5 flags *0"), "{shown}");
    }
    let shown = ask(&mut connection, &format!("CONFIG INFO {PORT}"));
    let wanted = "$4 type $7 numeric $5 flags *0 $5 range *2 $1 0 $5 65535";
    assert!(shown.ends_with(wanted), "{shown}");
}

#[test]
fn from_the_file_and_written_to_it() {
    let file = format!("hotkeep-client-places-{}", free_port().unwrap());
    let path = std::env::temp_dir().join(file);
    fs::write(&path, format!("{PORT} 7\n{V4} 192.0.2.1\n{V6} ::1\n")).unwrap();
    let server = start_server_with(&[path.to_str().unwrap()], &[]);
    let mut connection = server.connect("");
    for (name, value) in [(PORT, "7"), (V4, "192.0.2.1"), (V6, "::1")] {
        expect_setting(&mut connection, name, value);
    }
    set(
        &mut connection,
        &[(PORT, "8"), (V4, "192.0.2.2"), (V6, "::2")],
    );
    run(&mut connection, "CONFIG REWRITE", OK);
    let text = fs::read_to_string(&path).unwrap();
    fs::remove_file(&path).unwrap();
    let lines: Vec<_> = text.lines().take(3).collect();
    let wanted = [
        format!("{PORT} 8"),
        format!("{V4} \"192.0.2.2\""),
        format!("{V6} \"::2\""),
    ];
    assert_eq!(lines, wanted);
}

#[test]
fn clients_of_all_servers_see_the_place() {
    let servers = start_cluster_with_replicas(2, &[0]);
    let mut first = servers[0].connect("first: ");
    let mut second = servers[1].connect("second: ");
    let mut replica = servers[2].connect("replica: ");
    set(&mut replica, &[(PORT, "7002")]);
    let id = ask(&mut first, "CLUSTER MYID").split_off("$40 ".len());
    let own = servers[0].port();
    let bus_port = ask(&mut first, "CLUSTER NODES");
    let bus_port = bus_port.split(&format!(":{own}@")).nth(1).unwrap();
    let bus_port: String = bus_port.chars().take_while(char::is_ascii_digit).collect();
    for (pairs, address, port) in [
        (&[(PORT, "7000")][..], "127.0.0.1", 7000),
        (&[(V4, "192.0.2.1"), (V6, "2001:db8::1")], "192.0.2.1", 7000),
        (&[(PORT, "0")], "192.0.2.1", own),
        (&[(V4, "")], "127.0.0.1", own),
    ] {
        set(&mut first, pairs);
        let length = address.len();
        let shown = format!("${length} {address}");
        let moved = format!("-MOVED 3300 {address}:{port}");
        wait_for(&mut second, "GET b", &moved);
        for connection in [&mut first, &mut second] {
            let node = format!("{id} {address}:{port}@{bus_port} ");
            wait_for(connection, "CLUSTER NODES", &node);
            let slot = format!("*4 {shown} :{port} $40 {id}");
            wait_for(connection, "CLUSTER SLOTS", &slot);
            let shard = format!("$4 port :{port} $2 ip {shown} $8 endpoint {shown}");
            wait_for(connection, "CLUSTER SHARDS", &shard);
            let line = format!("CLUSTER REPLICAS {id}");
            wait_for(connection, &line, " 127.0.0.1:7002@");
        }
    }
    let info = ask(&mut replica, "INFO replication");
    assert!(info.contains("master_link_status:up"), "{info}");
}

#[test]
fn requests_are_passed_on_to_the_true_place() {
    let servers = start_cluster(2);
    let mut first = servers[0].connect("first: ");
    let mut second = servers[1].connect("second: ");
    if ask(&mut first, "INFO server").contains("server_name:valkey") {
        return;
    }
    set(&mut first, &[(PORT, "1"), (V4, "192.0.2.1")]);
    wait_for(&mut second, "GET b", "-MOVED 3300 192.0.2.1:1");
    set(&mut second, &[("cluster-forward-requests", "yes")]);
    run(&mut second, "SET b 1", OK);
    run(&mut first, "GET b", b"$1\r\n1\r\n");
}
