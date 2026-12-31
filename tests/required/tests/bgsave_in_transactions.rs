use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, set_many, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const KEYS: usize = 50_000;
const SIZE: usize = 1000;
const QUEUED: &[u8] = b"+QUEUED\r\n";
const SCHEDULED: &[u8] = b"+Background saving scheduled\r\n";
const RUNNING: &[u8] = b"-ERR Background save already in progress\r\n";
const NOT_RUNNING: &[u8] = b"-ERR Background saving is currently not in progress or scheduled\r\n";

fn information(connection: &mut Connection) -> String {
    connection.send(&request(&[b"INFO", b"persistence"]));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap()
}

fn start_after_kill(server: &OwnServer) -> Connection {
    server.start_again();
    let mut connection = server.connect("started again: ");
    let deadline = Instant::now() + PATIENCE;
    while !information(&mut connection).contains("\r\nloading:0\r\n") {
        assert!(Instant::now() < deadline, "the keys are not loaded");
        sleep(PAUSE);
    }
    connection
}

fn transact(connection: &mut Connection, steps: &[(&str, &[u8])]) {
    run(connection, "MULTI", OK);
    for (line, _) in steps {
        run(connection, line, QUEUED);
    }
    let replies = steps.iter().map(|(_, reply)| *reply);
    let count = format!("*{}\r\n", steps.len()).into_bytes();
    let replies: Vec<_> = [&*count].into_iter().chain(replies).collect();
    run(connection, "EXEC", &replies.concat());
}

#[test]
fn bgsave_saves_after_the_transaction() {
    let server = start_server();
    let mut connection = server.connect("");
    let steps = [
        ("SET first 1", OK),
        ("BGSAVE", SCHEDULED),
        ("BGSAVE SCHEDULE", SCHEDULED),
        (
            "BGSAVE CANCEL",
            b"+Scheduled background saving cancelled\r\n",
        ),
        ("BGSAVE CANCEL", NOT_RUNNING),
        ("BGSAVE x", b"-ERR syntax error\r\n"),
        ("BGSAVE", SCHEDULED),
        ("SET last 2", OK),
    ];
    transact(&mut connection, &steps);
    run(&mut connection, "PING", b"+PONG\r\n");
    let deadline = Instant::now() + PATIENCE;
    while !information(&mut connection).contains("changes_since_last_save:0\r\n") {
        assert!(Instant::now() < deadline, "the data is not saved");
        sleep(PAUSE);
    }
    let mut connection = start_after_kill(&server);
    run(&mut connection, "GET first", &bulk(b"1"));
    run(&mut connection, "GET last", &bulk(b"2"));
}

#[test]
fn bgsave_is_refused_during_a_save() {
    let server = start_server();
    let mut connection = server.connect("");
    set_many(&mut connection, "key", 0..KEYS, SIZE);
    let words = ["BGSAVE", "MULTI", "BGSAVE", "EXEC"];
    let lines = words.map(|word| request(&[word.as_bytes()]));
    connection.send(&lines.concat());
    let started: [&[u8]; 5] = [
        b"+Background saving started\r\n",
        OK,
        QUEUED,
        b"*1\r\n",
        RUNNING,
    ];
    connection.expect_reply(&started.concat());
}
