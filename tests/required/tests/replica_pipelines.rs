use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const READ_ONLY: &[u8] = b"-READONLY You can't write against a read only replica.\r\n";
const WRITERS: usize = 4;
const ROUNDS: usize = 200;

struct Pair {
    primary: OwnServer,
    replica: OwnServer,
    first: Connection,
    second: Connection,
}

fn words(line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    request(&words)
}

fn information(connection: &mut Connection) -> String {
    connection.send(&words("INFO replication"));
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let size = str::from_utf8(&line[1..line.len() - 2]).unwrap();
    let text = connection.receive_exactly(size.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap()
}

fn wait_for(connection: &mut Connection, part: &str) {
    let start = Instant::now();
    while !information(connection).contains(part) {
        assert!(start.elapsed() < PATIENCE, "no {part}");
        sleep(PAUSE);
    }
}

fn start_pair() -> Pair {
    let (primary, replica) = (start_server(), start_server());
    let mut first = primary.connect("primary: ");
    let mut second = replica.connect("replica: ");
    run(
        &mut second,
        &format!("REPLICAOF 127.0.0.1 {}", primary.port()),
        OK,
    );
    wait_for(&mut second, "master_link_status:up");
    wait_for(&mut first, "state=online");
    Pair {
        primary,
        replica,
        first,
        second,
    }
}

fn write_together(pair: &Pair) {
    scope(|scope| {
        for writer in 0..WRITERS {
            let mut connection = pair.primary.connect("writer: ");
            scope.spawn(move || {
                for round in 0..ROUNDS {
                    let lines = [
                        format!("SET last {writer}:{round}"),
                        format!("SET own:{writer} {round}"),
                        "SET turn 100".into(),
                        format!("HSET hash last {writer}:{round}"),
                    ];
                    let sent: Vec<_> = lines.iter().flat_map(|line| words(line)).collect();
                    connection.send(&sent);
                    connection.expect_reply_within(&[OK, OK, OK].concat(), PATIENCE);
                    let added = connection.receive_exactly_within(4, PATIENCE);
                    assert!([&b":0\r\n"[..], b":1\r\n"].contains(&&*added));
                }
            });
        }
    });
}

fn read_text(connection: &mut Connection, line: &str) -> Vec<u8> {
    connection.send(&words(line));
    let start = connection.receive_exactly(4);
    let size = usize::from(start[1] - b'0');
    connection.receive_exactly(size + 2)[..size].into()
}

#[test]
fn the_last_of_many_pipelined_writes_is_the_same_on_the_replica() {
    let mut pair = start_pair();
    write_together(&pair);
    run(&mut pair.first, "SET mark 1", OK);
    run(&mut pair.first, "WAIT 1 20000", b":1\r\n");
    for line in ["GET last", "HGET hash last"] {
        let value = read_text(&mut pair.first, line);
        run(&mut pair.second, line, &bulk(&value));
    }
    let last = bulk((ROUNDS - 1).to_string().as_bytes());
    for writer in 0..WRITERS {
        run(&mut pair.second, &format!("GET own:{writer}"), &last);
    }
}

#[test]
fn a_replica_answers_a_pipeline_of_reads_and_refused_writes() {
    let mut pair = start_pair();
    run(&mut pair.first, "SET text 1", OK);
    run(&mut pair.first, "HSET hash field 2", b":1\r\n");
    run(&mut pair.first, "WAIT 1 20000", b":1\r\n");
    let lines = [
        "GET text",
        "SET text 3",
        "GET text",
        "INCR text",
        "HGET hash field",
        "HSET hash field 4",
        "HGET hash field",
        "EXPIRE text 10",
        "TTL text",
    ];
    let sent: Vec<_> = lines.iter().flat_map(|line| words(line)).collect();
    pair.second.send(&sent);
    let (text, field) = (bulk(b"1"), bulk(b"2"));
    let expected = [
        &text[..],
        READ_ONLY,
        &text,
        READ_ONLY,
        &field,
        READ_ONLY,
        &field,
        READ_ONLY,
        b":-1\r\n",
    ];
    pair.second.expect_reply(&expected.concat());
}

#[test]
fn a_primary_without_its_replica_goes_on_and_a_new_one_gets_all() {
    let mut pair = start_pair();
    pair.replica.kill();
    wait_for(&mut pair.first, "connected_slaves:0");
    write_together(&pair);
    run(&mut pair.first, "INCR turn", b":101\r\n");
    pair.replica.start_again();
    let mut second = pair.replica.connect("replica again: ");
    let line = format!("REPLICAOF 127.0.0.1 {}", pair.primary.port());
    run(&mut second, &line, OK);
    wait_for(&mut second, "master_link_status:up");
    wait_for(&mut pair.first, "state=online");
    run(&mut pair.first, "INCR turn", b":102\r\n");
    run(&mut pair.first, "WAIT 1 20000", b":1\r\n");
    run(&mut second, "GET turn", &bulk(b"102"));
}
