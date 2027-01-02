use support::{Connection, OK, OwnServer, request, run, start_server};

const PONG: &[u8] = b"+PONG\r\n";

fn split(line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    request(&words)
}

fn ask(connection: &mut Connection, lines: &[&str]) -> String {
    let requests = lines.iter().chain(&["PING"]).map(|line| split(line));
    connection.send(&requests.collect::<Vec<_>>().concat());
    let mut received = Vec::new();
    while !received.ends_with(PONG) {
        received.extend(connection.receive_exactly(1));
    }
    received.truncate(received.len() - PONG.len());
    String::from_utf8(received).unwrap()
}

/// A server, a connection that may do everything, and one of the user alice, who may also use PING.
fn start(rules: &str) -> (OwnServer, Connection, Connection) {
    let server = start_server();
    let mut connection = server.connect("default: ");
    let line = format!("ACL SETUSER alice on nopass {rules} +ping");
    run(&mut connection, &line, OK);
    let mut alice = server.connect("alice: ");
    run(&mut alice, "AUTH alice anything", OK);
    (server, connection, alice)
}

/// The fields of the entries in ACL LOG, the newest first.
fn read_log(connection: &mut Connection, line: &str) -> Vec<Vec<(String, String)>> {
    let log = ask(connection, &[line]);
    let entries = log.split("*20\r\n").skip(1);
    let read = entries.map(|entry| {
        let values = entry
            .split("\r\n")
            .filter(|line| !line.starts_with('$') && !line.is_empty());
        let values: Vec<_> = values.map(String::from).collect();
        let pairs = values.chunks(2);
        pairs
            .map(|pair| (pair[0].clone(), pair[1].clone()))
            .collect()
    });
    read.collect()
}

fn field(entry: &[(String, String)], wanted: &str) -> String {
    let found = entry.iter().find(|(name, _)| name == wanted);
    found
        .unwrap_or_else(|| panic!("no {wanted} in {entry:?}"))
        .1
        .clone()
}

fn show(entry: &[(String, String)]) -> String {
    ["count", "reason", "context", "object", "username"]
        .map(|name| field(entry, name))
        .join(" ")
}

fn expect_log(connection: &mut Connection, expected: &[&str]) {
    let log = read_log(connection, "ACL LOG");
    let shown: Vec<_> = log.iter().map(|entry| show(entry)).collect();
    assert_eq!(shown, expected);
}

#[test]
fn refused_commands_are_logged() {
    let (_server, mut connection, mut alice) = start("~a* &news +@all -incr -config|set db=0");
    for line in [
        "INCR a1",
        "CONFIG SET maxmemory 0",
        "MGET a1 d1",
        "PUBLISH other 1",
        "SELECT 3",
        "AUTH bob wrong",
    ] {
        assert!(ask(&mut alice, &[line]).starts_with('-'), "{line}");
    }
    expect_log(
        &mut connection,
        &[
            ":1 auth toplevel AUTH bob",
            ":1 database toplevel 3 alice",
            ":1 channel toplevel other alice",
            ":1 key toplevel d1 alice",
            ":1 command toplevel config|set alice",
            ":1 command toplevel incr alice",
        ],
    );
    run(&mut connection, "ACL LOG RESET", OK);
    run(&mut connection, "ACL LOG", b"*0\r\n");
}

#[test]
fn an_entry_describes_the_client_and_the_time() {
    let (_server, mut connection, mut alice) = start("~a* +get");
    ask(&mut alice, &["GET d1", "GET d2"]);
    let log = read_log(&mut connection, "ACL LOG 1");
    assert_eq!(log.len(), 1);
    let entry = &log[0];
    assert_eq!(field(entry, "object"), "d2");
    assert_eq!(field(entry, "entry-id"), ":1");
    let client = field(entry, "client-info");
    assert!(
        client.contains(" user=alice ") && client.contains(" cmd=get "),
        "{client}"
    );
    assert!(field(entry, "age-seconds").parse::<f64>().unwrap() < 20.0);
    let created = field(entry, "timestamp-created");
    assert!(created.len() == 14, "{created}");
    assert_eq!(field(entry, "timestamp-last-updated"), created);
    let names: Vec<_> = entry.iter().map(|(name, _)| name.as_str()).collect();
    let expected = "count reason context object username age-seconds client-info entry-id \
                    timestamp-created timestamp-last-updated";
    assert_eq!(names.join(" "), expected);
}

#[test]
fn similar_entries_are_counted_together() {
    let (_server, mut connection, mut alice) = start("~a* +get");
    ask(&mut alice, &["GET d1", "GET d2", "GET d1", "GET d1"]);
    let expected = [":3 key toplevel d1 alice", ":1 key toplevel d2 alice"];
    expect_log(&mut connection, &expected);
    let log = read_log(&mut connection, "ACL LOG");
    assert_eq!(field(&log[0], "entry-id"), ":0");
}

#[test]
fn transactions_and_scripts_are_named() {
    let (_server, mut connection, mut alice) = start("~a* +@all -incr");
    ask(&mut alice, &["MULTI", "INCR a1", "DISCARD"]);
    alice.send(&request(&[
        b"EVAL",
        b"return redis.pcall('GET', 'd1')",
        b"0",
    ]));
    alice.send(&split("PING"));
    let mut received = Vec::new();
    while !received.ends_with(PONG) {
        received.extend(alice.receive_exactly(1));
    }
    let expected = [":1 key lua d1 alice", ":1 command multi incr alice"];
    expect_log(&mut connection, &expected);
    for line in ["ACL LOG RESET", "ACL SETUSER alice +incr"] {
        run(&mut connection, line, OK);
    }
    run(&mut alice, "MULTI", OK);
    run(&mut alice, "INCR a1", b"+QUEUED\r\n");
    run(&mut connection, "ACL SETUSER alice -incr", OK);
    ask(&mut alice, &["EXEC"]);
    expect_log(&mut connection, &[":1 command multi incr alice"]);
}

#[test]
fn the_length_of_the_log_is_a_setting() {
    let (_server, mut connection, mut alice) = start("~a* +get");
    run(&mut connection, "CONFIG SET acllog-max-len 2", OK);
    ask(&mut alice, &["GET d1", "GET d2", "GET d3"]);
    let expected = [":1 key toplevel d3 alice", ":1 key toplevel d2 alice"];
    expect_log(&mut connection, &expected);
    run(&mut connection, "ACL LOG -1", b"*0\r\n");
    let error = b"-ERR value is not an integer or out of range\r\n";
    run(&mut connection, "ACL LOG a", error);
    run(&mut connection, "CONFIG SET acllog-max-len 0", OK);
    ask(&mut alice, &["GET d4"]);
    run(&mut connection, "ACL LOG", b"*0\r\n");
}

#[test]
fn info_counts_refused_commands() {
    let (_server, mut connection, mut alice) = start("~a* &news +@all -incr db=0");
    let lines = [
        "INCR a1",
        "GET d1",
        "GET d1",
        "PUBLISH other 1",
        "SELECT 3",
        "AUTH bob wrong",
    ];
    ask(&mut alice, &lines);
    let information = ask(&mut connection, &["INFO stats"]);
    for (name, count) in [
        ("auth", 1),
        ("cmd", 1),
        ("key", 2),
        ("channel", 1),
        ("tls_cert", 0),
        ("db", 1),
    ] {
        let line = format!("\r\nacl_access_denied_{name}:{count}\r\n");
        assert!(information.contains(&line), "{line}: {information}");
    }
}

#[test]
fn new_users_may_listen_to_all_channels_if_the_setting_says_so() {
    let (_server, mut connection, _) = start("");
    run(
        &mut connection,
        "CONFIG SET acl-pubsub-default allchannels",
        OK,
    );
    for (line, shown) in [
        ("ACL SETUSER bob", "user bob off &* -@all"),
        (
            "ACL SETUSER bob (+get)",
            "user bob off &* -@all (&* -@all +get)",
        ),
        ("ACL SETUSER bob reset", "user bob off &* -@all"),
    ] {
        run(&mut connection, line, OK);
        let listed = ask(&mut connection, &["ACL LIST"]);
        assert!(listed.contains(&format!("\r\n{shown}\r\n")), "{listed}");
    }
    run(
        &mut connection,
        "CONFIG SET acl-pubsub-default resetchannels",
        OK,
    );
    run(&mut connection, "ACL SETUSER bob reset", OK);
    let listed = ask(&mut connection, &["ACL LIST"]);
    assert!(
        listed.contains("\r\nuser bob off resetchannels -@all\r\n"),
        "{listed}"
    );
}

#[test]
fn old_rules_about_payloads_are_ignored() {
    let (_server, mut connection, _) = start("sanitize-payload skip-sanitize-payload");
    let listed = ask(&mut connection, &["ACL LIST"]);
    let line = "\r\nuser alice on nopass resetchannels -@all +ping\r\n";
    assert!(listed.contains(line), "{listed}");
}
