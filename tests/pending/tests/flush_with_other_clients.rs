use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::scope;
use support::{Connection, MISSING, OK, exchange, on_connection, request, run};

const WRITERS: usize = 3;
const FLUSHES: usize = 200;
const TOGETHER: usize = 8;
const LEFT: usize = 200;

fn command(line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    request(&words)
}

fn read_line(connection: &mut Connection) -> Vec<u8> {
    let mut line = connection.receive_exactly(4);
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    line
}

fn work(connection: &mut Connection, writer: usize) {
    let keys: Vec<_> = (0..TOGETHER).map(|n| format!("together-{n}")).collect();
    run(
        connection,
        &format!("MSET {} value", keys.join(" value ")),
        OK,
    );
    let look = [
        command("MULTI"),
        command(&format!("EXISTS {}", keys.join(" "))),
        command("EXEC"),
    ];
    exchange(connection, &look.concat(), b"+OK\r\n+QUEUED\r\n*1\r\n");
    let present = read_line(connection);
    assert!(
        [b":0\r\n", b":8\r\n"].contains(&present.as_slice().try_into().unwrap()),
        "a part of the keys is there: {}",
        present.escape_ascii()
    );
    run(connection, &format!("SET string-{writer} value"), OK);
    connection.send(&command(&format!("GET string-{writer}")));
    if read_line(connection) != MISSING {
        connection.expect_reply(b"value\r\n");
    }
    for line in [
        format!("RPUSH list-{writer} a"),
        format!("INCR number-{writer}"),
    ] {
        connection.send(&command(&line));
        let reply = read_line(connection);
        assert!(
            reply[0] == b':' && reply[1] != b'0',
            "{line} was answered \"{}\"",
            reply.escape_ascii()
        );
    }
}

#[test]
fn other_clients_work_on() {
    let flushing = AtomicBool::new(true);
    scope(|scope| {
        for writer in 0..WRITERS {
            let flushing = &flushing;
            scope.spawn(move || {
                on_connection(|connection| {
                    while flushing.load(Ordering::Relaxed) {
                        work(connection, writer);
                    }
                    for number in 0..LEFT {
                        run(connection, &format!("SET left-{writer}-{number} value"), OK);
                    }
                });
            });
        }
        scope.spawn(|| {
            on_connection(|connection| {
                for number in 0..FLUSHES {
                    let lines = ["FLUSHALL", "FLUSHDB ASYNC", "FLUSHALL ASYNC", "FLUSHDB"];
                    run(connection, lines[number % lines.len()], OK);
                    run(connection, "SET between value", OK);
                }
                flushing.store(false, Ordering::Relaxed);
            });
        });
    });
    on_connection(|connection| {
        for writer in 0..WRITERS {
            for number in 0..LEFT {
                run(
                    connection,
                    &format!("GET left-{writer}-{number}"),
                    b"$5\r\nvalue\r\n",
                );
            }
        }
        run(connection, "FLUSHALL", OK);
        run(connection, "DBSIZE", b":0\r\n");
    });
}
