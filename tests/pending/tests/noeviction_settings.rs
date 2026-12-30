use support::{Connection, OK, OwnServer, array, bulk, get, request, run, start_server};

const OUT_OF_MEMORY: &[u8] = b"-OOM command not allowed when used memory > 'maxmemory'.\r\n";
const LIMIT: &str = "1000000000";

fn start_with_noeviction() -> (OwnServer, Connection) {
    let server = start_server();
    let mut connection = server.connect("");
    let line = format!("CONFIG SET maxmemory {LIMIT} maxmemory-policy noeviction");
    run(&mut connection, &line, OK);
    expect_settings(&mut connection, LIMIT, "noeviction");
    (server, connection)
}

fn expect_settings(connection: &mut Connection, limit: &str, rule: &str) {
    let reply = array(&["maxmemory", limit]);
    run(connection, "CONFIG GET maxmemory", &reply);
    let reply = array(&["maxmemory-policy", rule]);
    run(connection, "CONFIG GET maxmemory-policy", &reply);
}

fn expect_error(connection: &mut Connection, line: &str) {
    println!("{line}");
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let reply = String::from_utf8(reply).unwrap();
    assert!(reply.starts_with("-ERR "), "{line} gave {reply:?}");
}

#[test]
fn rule_can_be_changed_and_read() {
    let (_server, mut connection) = start_with_noeviction();
    for rule in ["allkeys-lru", "noeviction", "noeviction", "allkeys-lru"] {
        let line = format!("CONFIG SET maxmemory-policy {rule}");
        run(&mut connection, &line, OK);
        expect_settings(&mut connection, LIMIT, rule);
    }
}

#[test]
fn capital_letters() {
    let (_server, mut connection) = start_with_noeviction();
    for (rule, shown) in [("ALLKEYS-LRU", "allkeys-lru"), ("NoEviction", "noeviction")] {
        let line = format!("config set MAXMEMORY-Policy {rule}");
        run(&mut connection, &line, OK);
        expect_settings(&mut connection, LIMIT, shown);
    }
}

#[test]
fn unknown_rule_changes_nothing() {
    let (_server, mut connection) = start_with_noeviction();
    for rule in ["unknown", "noevictions", "no-eviction", "allkeys", "0", ""] {
        let line = format!("CONFIG SET maxmemory-policy {rule}");
        expect_error(&mut connection, &line);
        expect_settings(&mut connection, LIMIT, "noeviction");
    }
}

#[test]
fn error_in_one_setting_changes_none() {
    let (_server, mut connection) = start_with_noeviction();
    for pairs in [
        "maxmemory 1 maxmemory-policy unknown",
        "maxmemory-policy unknown maxmemory 1",
        "maxmemory-policy allkeys-lru maxmemory bad",
        "maxmemory bad maxmemory-policy allkeys-lru",
        "maxmemory-policy allkeys-lru maxmemory 1 unknown 1",
        "unknown 1 maxmemory-policy allkeys-lru maxmemory 1",
        "maxmemory-policy allkeys-lru slowlog-log-slower-than bad",
        "maxmemory-policy allkeys-lru maxmemory-policy allkeys-lru",
    ] {
        expect_error(&mut connection, &format!("CONFIG SET {pairs}"));
        expect_settings(&mut connection, LIMIT, "noeviction");
    }
}

#[test]
fn limit_and_rule_in_one_command() {
    let (_server, mut connection) = start_with_noeviction();
    run(&mut connection, "SET a v", OK);
    let line = "CONFIG SET maxmemory-policy noeviction maxmemory 1";
    run(&mut connection, line, OK);
    expect_settings(&mut connection, "1", "noeviction");
    run(&mut connection, "SET b v", OUT_OF_MEMORY);
    get(&mut connection, b"a", &bulk(b"v"));
    let line = "CONFIG SET maxmemory 0 maxmemory-policy allkeys-lru";
    run(&mut connection, line, OK);
    expect_settings(&mut connection, "0", "allkeys-lru");
    run(&mut connection, "SET b v", OK);
    run(&mut connection, "DBSIZE", b":2\r\n");
}

#[test]
fn rule_in_a_transaction() {
    let (_server, mut connection) = start_with_noeviction();
    run(&mut connection, "MULTI", OK);
    let line = "CONFIG SET maxmemory-policy allkeys-lru";
    run(&mut connection, line, b"+QUEUED\r\n");
    let line = "CONFIG GET maxmemory-policy";
    run(&mut connection, line, b"+QUEUED\r\n");
    let shown = array(&["maxmemory-policy", "allkeys-lru"]);
    run(
        &mut connection,
        "EXEC",
        &[b"*2\r\n+OK\r\n", &*shown].concat(),
    );
    expect_settings(&mut connection, LIMIT, "allkeys-lru");
}
