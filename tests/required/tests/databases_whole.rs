use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, array, bulk, expect_members, on_connection, request, run};

const FORMS: [&str; 6] = [
    "FLUSHDB",
    "FLUSHDB ASYNC",
    "FLUSHDB SYNC",
    "FLUSHALL",
    "FLUSHALL ASYNC",
    "FLUSHALL SYNC",
];
const NAMES: [(usize, &[&str]); 3] = [(0, &["a", "both"]), (3, &["b", "both", "c"]), (15, &["d"])];

fn select(connection: &mut Connection, database: usize) {
    run(connection, &format!("SELECT {database}"), OK);
}

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn expect_names(connection: &mut Connection, database: usize, names: &[&str]) {
    let count = names.len();
    let start = format!("*{count}\r\n");
    select(connection, database);
    run(connection, "DBSIZE", format!(":{count}\r\n").as_bytes());
    send(connection, "KEYS *");
    expect_members(connection, start.as_bytes(), names);
    send(connection, "SCAN 0 COUNT 1000");
    let start = format!("*2\r\n$1\r\n0\r\n{start}");
    expect_members(connection, start.as_bytes(), names);
    if names.is_empty() {
        run(connection, "RANDOMKEY", MISSING);
        return;
    }
    let replies: Vec<_> = names.iter().map(|name| bulk(name.as_bytes())).collect();
    for _ in 0..20 {
        send(connection, "RANDOMKEY");
        let mut reply = connection.receive_exactly(4);
        let rest = usize::from(reply[1] - b'0') + 2;
        reply.extend(connection.receive_exactly(rest));
        assert!(replies.contains(&reply), "\"{}\"", reply.escape_ascii());
    }
}

fn fill(connection: &mut Connection) {
    for (database, names) in NAMES {
        select(connection, database);
        for name in names {
            run(connection, &format!("SET {name} {database}"), OK);
        }
    }
}

fn check_flush(connection: &mut Connection, form: &str, selected: usize) {
    fill(connection);
    select(connection, selected);
    run(connection, form, OK);
    for (database, names) in NAMES {
        let flushed = form.starts_with("FLUSHALL") || database == selected;
        expect_names(connection, database, if flushed { &[] } else { names });
    }
}

fn check_watched_key(connection: &mut Connection, form: &str, reply: &[u8]) {
    select(connection, 3);
    run(connection, "SET watched value", OK);
    run(connection, "WATCH watched", OK);
    select(connection, 0);
    run(connection, form, OK);
    run(connection, "MULTI", OK);
    run(connection, "PING", b"+QUEUED\r\n");
    run(connection, "EXEC", reply);
}

fn check_expired_keys_nobody_reads(connection: &mut Connection) {
    select(connection, 13);
    run(connection, "SET unread value PX 1", OK);
    run(connection, "SET unread-2 value PX 1", OK);
    let start = Instant::now();
    loop {
        send(connection, "DBSIZE");
        if connection.receive_exactly(4) == b":0\r\n" {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "still there");
        sleep(Duration::from_millis(10));
    }
}

#[test]
fn all_keys_of_one_database_and_of_all() {
    on_connection(|connection| {
        for database in 0..16 {
            expect_names(connection, database, &[]);
        }
        fill(connection);
        for (database, names) in NAMES {
            expect_names(connection, database, names);
        }
        expect_names(connection, 1, &[]);
        select(connection, 15);
        run(connection, "KEYS both", b"*0\r\n");
        run(connection, "RENAME d e", OK);
        expect_names(connection, 15, &["e"]);
        run(connection, "SCAN 0 MATCH d", b"*2\r\n$1\r\n0\r\n*0\r\n");
        run(connection, "DEL e both", b":1\r\n");
        expect_names(connection, 15, &[]);
        select(connection, 3);
        run(connection, "KEYS c", &array(&["c"]));
        for form in FORMS {
            for selected in [0, 1, 3] {
                check_flush(connection, form, selected);
            }
        }
        fill(connection);
        select(connection, 3);
        run(connection, "MULTI", OK);
        for line in [
            "FLUSHDB",
            "DBSIZE",
            "SELECT 0",
            "DBSIZE",
            "FLUSHALL",
            "SELECT 15",
            "DBSIZE",
        ] {
            run(connection, line, b"+QUEUED\r\n");
        }
        run(
            connection,
            "EXEC",
            b"*7\r\n+OK\r\n:0\r\n+OK\r\n:2\r\n+OK\r\n+OK\r\n:0\r\n",
        );
        for form in ["FLUSHDB", "FLUSHDB ASYNC"] {
            check_watched_key(connection, form, b"*1\r\n+PONG\r\n");
        }
        for form in ["FLUSHALL", "FLUSHALL ASYNC"] {
            check_watched_key(connection, form, b"*-1\r\n");
        }
        check_expired_keys_nobody_reads(connection);
    });
}
