use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, bulk, exchange, request, run, start_server_with};

const ENDED: Duration = Duration::from_millis(50);
const SIZES: [usize; 2] = [3, 600];
const WRITES: [Write; 18] = [
    ("HSET hash f0 9", ":1\r\n", "9", 0, 1),
    ("HSET hash f0 8 f0 9", ":1\r\n", "9", 0, 2),
    ("HSET hash f0 9 last 5 new 1", ":2\r\n", "9", 1, 3),
    ("HSET hash last 5", ":0\r\n", "", 0, 1),
    ("HMSET hash f0 9", "+OK\r\n", "9", 0, 1),
    ("HSETNX hash f0 9", ":1\r\n", "9", 0, 1),
    ("HSETNX hash last 9", ":0\r\n", "", 0, 0),
    ("HINCRBY hash f0 3", ":3\r\n", "3", 0, 1),
    ("HINCRBYFLOAT hash f0 1.5", "$3\r\n1.5\r\n", "1.5", 0, 1),
    ("HSETEX hash FIELDS 1 f0 9", ":1\r\n", "9", 0, 1),
    ("HSETEX hash KEEPTTL FIELDS 1 f0 9", ":1\r\n", "9", 0, 1),
    ("HSETEX hash FNX FIELDS 1 f0 9", ":1\r\n", "9", 0, 1),
    ("HSETEX hash FXX FIELDS 1 f0 9", ":0\r\n", "", 0, 0),
    ("HSETEX hash PXAT 1 FIELDS 1 f0 9", ":1\r\n", "", -1, 1),
    ("HDEL hash f0 none", ":0\r\n", "", 0, 0),
    ("HDEL hash f0 other", ":1\r\n", "", -1, 1),
    (
        "HGETDEL hash FIELDS 2 f0 other",
        "*2\r\n$-1\r\n$1\r\n5\r\n",
        "",
        -1,
        1,
    ),
    (
        "HEXPIRE hash 1000 FIELDS 2 f0 other",
        "*2\r\n:-2\r\n:1\r\n",
        "",
        0,
        1,
    ),
];

type Write = (&'static str, &'static str, &'static str, i64, i64);

fn start(check: impl Fn(&mut Connection)) {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let mut connection = server.connect("");
    run(&mut connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    check(&mut connection);
}

fn fill(connection: &mut Connection, ended: usize) {
    run(connection, "FLUSHALL", OK);
    let names: Vec<_> = (0..ended).map(|field| format!("f{field}")).collect();
    let mut words = vec!["HSET", "hash", "last", "5", "other", "5"];
    words.extend(names.iter().flat_map(|name| [name.as_str(), "5"]));
    let words: Vec<_> = words.into_iter().map(str::as_bytes).collect();
    let reply = format!(":{}\r\n", ended + 2);
    exchange(connection, &request(&words), reply.as_bytes());
    let line = format!("HPEXPIRE hash 1 FIELDS {ended} {}", names.join(" "));
    let reply = format!("*{ended}\r\n{}", ":1\r\n".repeat(ended));
    run(connection, &line, reply.as_bytes());
    sleep(ENDED);
}

fn expect_length(connection: &mut Connection, length: i64) {
    run(connection, "HLEN hash", format!(":{length}\r\n").as_bytes());
}

fn count_changes(connection: &mut Connection) -> i64 {
    connection.send(&request(&[b"INFO", b"persistence"]));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length: usize = start[1..].trim_end().parse().unwrap();
    let reply = String::from_utf8(connection.receive_exactly(length + 2)).unwrap();
    let mut lines = reply.lines();
    let count = lines.find_map(|line| line.strip_prefix("rdb_changes_since_last_save:"));
    count.unwrap().parse().unwrap()
}

#[test]
fn a_write_takes_an_ended_field_as_new_and_leaves_the_others() {
    start(|connection| {
        for ended in SIZES {
            for (line, reply, value, added, _) in WRITES {
                fill(connection, ended);
                run(connection, line, reply.as_bytes());
                let value = match value {
                    "" => b"$-1\r\n".to_vec(),
                    _ => bulk(value.as_bytes()),
                };
                run(connection, "HGET hash f0", &value);
                run(connection, "HGET hash f1", b"$-1\r\n");
                expect_length(connection, ended as i64 + 2 + added);
            }
        }
    });
}

#[test]
fn a_write_to_an_ended_field_is_counted_as_one_change() {
    start(|connection| {
        for (line, reply, _, added, changes) in WRITES {
            fill(connection, 3);
            let before = count_changes(connection);
            run(connection, line, reply.as_bytes());
            assert_eq!(count_changes(connection) - before, changes, "{line}");
            expect_length(connection, 5 + added);
        }
    });
}

#[test]
fn a_field_that_is_written_again_does_not_end() {
    start(|connection| {
        for ended in SIZES {
            fill(connection, ended);
            run(connection, "HINCRBY hash f0 1", b":1\r\n");
            expect_length(connection, ended as i64 + 2);
            run(connection, "HINCRBY hash f0 1", b":2\r\n");
            run(connection, "HSETNX hash f0 1", b":0\r\n");
            run(
                connection,
                "HTTL hash FIELDS 2 f0 f1",
                b"*2\r\n:-1\r\n:-2\r\n",
            );
            run(connection, "DEBUG SET-ACTIVE-EXPIRE 1", OK);
            sleep(Duration::from_millis(500));
            expect_length(connection, 3);
            run(connection, "HGET hash f0", b"$1\r\n2\r\n");
            run(connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
        }
    });
}

#[test]
fn nothing_is_shown_after_all_fields_that_had_not_ended_are_removed() {
    start(|connection| {
        for ended in SIZES {
            fill(connection, ended);
            run(connection, "HDEL hash last", b":1\r\n");
            expect_length(connection, ended as i64 + 1);
            run(connection, "HDEL hash f0 other", b":1\r\n");
            run(connection, "HGETALL hash", b"*0\r\n");
            run(connection, "HINCRBY hash f0 1", b":1\r\n");
            run(connection, "HGETALL hash", b"*2\r\n$2\r\nf0\r\n$1\r\n1\r\n");
        }
    });
}

#[test]
fn a_transaction_and_a_script_leave_ended_fields() {
    start(|connection| {
        fill(connection, 3);
        run(connection, "MULTI", OK);
        run(connection, "HINCRBY hash f0 2", b"+QUEUED\r\n");
        run(connection, "HLEN hash", b"+QUEUED\r\n");
        run(connection, "EXEC", b"*2\r\n:2\r\n:5\r\n");
        let script = "EVAL return{redis.call('HSETNX',KEYS[1],'f1',7)} 1 hash";
        run(connection, script, b"*1\r\n:1\r\n");
        expect_length(connection, 5);
    });
}
