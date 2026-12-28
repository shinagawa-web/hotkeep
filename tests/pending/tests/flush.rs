use std::thread::sleep;
use std::time::Duration;
use support::{Connection, MISSING, OK, exchange, on_connection, request, run};

const KINDS: [&str; 5] = ["SET", "HSET", "RPUSH", "SADD", "ZADD"];
const KEYS: usize = 1000;
const BATCH: usize = 100;

const FORMS: [&str; 8] = [
    "FLUSHALL",
    "FLUSHDB",
    "FLUSHALL ASYNC",
    "FLUSHDB ASYNC",
    "FLUSHALL SYNC",
    "FLUSHDB SYNC",
    "flushall async",
    "FlushDB Sync",
];

fn fill(connection: &mut Connection) {
    for kind in KINDS {
        for start in (0..KEYS).step_by(BATCH) {
            let mut requests = Vec::new();
            for number in start..start + BATCH {
                let key = format!("{kind}-{number}");
                let words: &[&[u8]] = match kind {
                    "HSET" => &[b"HSET", key.as_bytes(), b"a", b"1"],
                    "ZADD" => &[b"ZADD", key.as_bytes(), b"1", b"a"],
                    _ => &[kind.as_bytes(), key.as_bytes(), b"a"],
                };
                requests.extend(request(words));
            }
            let reply = if kind == "SET" { OK } else { b":1\r\n" };
            exchange(connection, &requests, &reply.repeat(BATCH));
        }
    }
}

fn fill_large(connection: &mut Connection) {
    for kind in &KINDS[1..] {
        let mut line = format!("{kind} {kind}-large");
        for number in 0..KEYS {
            line += &match *kind {
                "HSET" => format!(" a-{number} {number}"),
                "ZADD" => format!(" {number} a-{number}"),
                _ => format!(" a-{number}"),
            };
        }
        run(connection, &line, format!(":{KEYS}\r\n").as_bytes());
    }
}

#[test]
fn every_form_removes_every_key() {
    on_connection(|connection| {
        for form in FORMS {
            println!("{form}");
            run(connection, form, OK);
            fill(connection);
            fill_large(connection);
            run(connection, "SET with-expiry old EX 5000", OK);
            run(connection, "SET short old PX 30", OK);
            run(connection, form, OK);
            run(connection, "DBSIZE", b":0\r\n");
            run(connection, "KEYS *", b"*0\r\n");
            run(connection, "RANDOMKEY", MISSING);
            run(
                connection,
                "SCAN 0 COUNT 100000",
                b"*2\r\n$1\r\n0\r\n*0\r\n",
            );
            run(connection, "GET SET-1", MISSING);
            run(connection, "GET with-expiry", MISSING);
            for kind in &KINDS[1..] {
                run(connection, &format!("TYPE {kind}-7"), b"+none\r\n");
                run(connection, &format!("TYPE {kind}-large"), b"+none\r\n");
            }
            run(connection, "SET with-expiry new", OK);
            run(connection, "TTL with-expiry", b":-1\r\n");
            run(connection, "SET short new", OK);
            run(connection, "RPUSH HSET-large a", b":1\r\n");
            sleep(Duration::from_millis(40));
            run(connection, "GET short", b"$3\r\nnew\r\n");
            run(connection, "DBSIZE", b":3\r\n");
        }
    });
}
