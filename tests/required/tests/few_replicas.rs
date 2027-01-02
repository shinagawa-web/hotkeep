use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, bulk, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const ERROR: &[u8] = b"-NOREPLICAS Not enough good replicas to write.\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";

fn ask(connection: &mut Connection, words: &[&str]) -> String {
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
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

fn wait_for(connection: &mut Connection, words: &[&str], text: &str) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let reply = ask(connection, words);
        if reply.contains(text) {
            return;
        }
        assert!(Instant::now() < deadline, "{words:?}: {reply}");
        sleep(PAUSE);
    }
}

#[test]
fn writes_are_refused_without_enough_replicas() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "SET key 1", OK);
    run(&mut connection, "CONFIG SET min-replicas-to-write 1", OK);
    for line in [
        "SET key 2",
        "DEL key",
        "INCR missing",
        "PFADD sketch a",
        "FLUSHALL",
        "LPOP missing",
    ] {
        run(&mut connection, line, ERROR);
    }
    run(&mut connection, "GET key", b"$1\r\n1\r\n");
    run(&mut connection, "GET missing", MISSING);
    run(&mut connection, "PUBLISH news 1", b":0\r\n");
    run(
        &mut connection,
        "SET key",
        b"-ERR wrong number of arguments for 'set' command\r\n",
    );
    run(&mut connection, "CONFIG SET min-replicas-to-write 0", OK);
    run(&mut connection, "SET key 2", OK);
}

#[test]
fn transactions_without_enough_replicas() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "CONFIG SET min-replicas-to-write 1", OK);
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "GET key", QUEUED);
    run(&mut connection, "SET key 1", ERROR);
    let error = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
    run(&mut connection, "EXEC", error);
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "GET key", QUEUED);
    run(&mut connection, "EXEC", b"*1\r\n$-1\r\n");
    run(&mut connection, "CONFIG SET min-replicas-to-write 0", OK);
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "SET key 1", QUEUED);
    let mut other = server.connect("other: ");
    run(&mut other, "CONFIG SET min-replicas-to-write 1", OK);
    let error =
        b"-EXECABORT Transaction discarded because of: NOREPLICAS Not enough good replicas \
        to write.\r\n";
    run(&mut connection, "EXEC", error);
    run(&mut connection, "GET key", MISSING);
}

#[test]
fn scripts_without_enough_replicas() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "CONFIG SET min-replicas-to-write 1", OK);
    let set = "return redis.call('set', KEYS[1], 1)";
    let reply = ask(&mut connection, &["EVAL", set, "1", "key"]);
    assert!(
        reply.starts_with("-NOREPLICAS Not enough good replicas to write."),
        "{reply}"
    );
    let caught = "return redis.pcall('set', KEYS[1], 1)['err']";
    let reply = ask(&mut connection, &["EVAL", caught, "1", "key"]);
    assert_eq!(
        reply.as_bytes(),
        bulk(b"NOREPLICAS Not enough good replicas to write.")
    );
    let reply = ask(
        &mut connection,
        &["EVAL", "return redis.call('get', KEYS[1])", "1", "key"],
    );
    assert_eq!(reply.as_bytes(), MISSING);
    let flagged = "#!lua\nreturn 1";
    assert_eq!(
        ask(&mut connection, &["EVAL", flagged, "0"]).as_bytes(),
        ERROR
    );
    let reading = "#!lua flags=no-writes\nreturn 1";
    assert_eq!(ask(&mut connection, &["EVAL", reading, "0"]), ":1\r\n");
}

#[test]
fn both_names_of_the_settings() {
    let server = start_server();
    let mut connection = server.connect("");
    for (one, other, value) in [
        ("min-replicas-to-write", "min-slaves-to-write", "0"),
        ("min-replicas-max-lag", "min-slaves-max-lag", "10"),
    ] {
        let shown = |name: &str, value: &str| {
            [
                b"*2\r\n".to_vec(),
                bulk(name.as_bytes()),
                bulk(value.as_bytes()),
            ]
            .concat()
        };
        run(
            &mut connection,
            &format!("CONFIG GET {one}"),
            &shown(one, value),
        );
        run(&mut connection, &format!("CONFIG SET {other} 3"), OK);
        run(
            &mut connection,
            &format!("CONFIG GET {one}"),
            &shown(one, "3"),
        );
        run(
            &mut connection,
            &format!("CONFIG GET {other}"),
            &shown(other, "3"),
        );
        let error = format!(
            "-ERR CONFIG SET failed (possibly related to argument '{one}') - argument must be \
             between 0 and 2147483647 inclusive\r\n"
        );
        run(
            &mut connection,
            &format!("CONFIG SET {one} -1"),
            error.as_bytes(),
        );
    }
}

#[test]
fn writes_are_taken_while_a_replica_follows() {
    let server = start_server();
    let mut connection = server.connect("first: ");
    assert!(!ask(&mut connection, &["INFO", "replication"]).contains("min_slaves_good_slaves"));
    run(
        &mut connection,
        "CONFIG SET min-replicas-to-write 1 min-replicas-max-lag 3",
        OK,
    );
    let info = ["INFO", "replication"];
    wait_for(&mut connection, &info, "min_slaves_good_slaves:0\r\n");
    let replica = start_server();
    let mut following = replica.connect("replica: ");
    run(
        &mut following,
        &format!("REPLICAOF 127.0.0.1 {}", server.port()),
        OK,
    );
    wait_for(&mut connection, &info, "min_slaves_good_slaves:1\r\n");
    run(&mut connection, "SET key 1", OK);
    wait_for(&mut following, &["GET", "key"], "$1\r\n1\r\n");
    replica.pause();
    wait_for(&mut connection, &["SET", "key", "2"], "-NOREPLICAS");
    run(&mut connection, "CONFIG SET min-replicas-max-lag 0", OK);
    run(&mut connection, "SET key 3", OK);
    run(&mut connection, "CONFIG SET min-replicas-max-lag 3", OK);
    replica.go_on();
    wait_for(&mut connection, &["SET", "key", "4"], "+OK");
    wait_for(&mut following, &["GET", "key"], "$1\r\n4\r\n");
}
