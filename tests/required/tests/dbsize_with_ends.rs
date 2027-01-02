use std::thread::{scope, sleep};
use std::time::Duration;
use support::{Connection, OK, request, run, start_server};

const ONE: &[u8] = b":1\r\n";
const ROUNDS: usize = 200;

/// Valkey counts a key that has ended until it is removed.
fn is_valkey(connection: &mut Connection) -> bool {
    connection.send(&request(&[b"INFO", b"server"]));
    let (received, _) = connection.receive_for(Duration::from_millis(200));
    String::from_utf8_lossy(&received).contains("server_name:valkey")
}

#[test]
fn dbsize_leaves_out_each_key_that_has_ended() {
    let server = start_server();
    let mut connection = server.connect("");
    if is_valkey(&mut connection) {
        return;
    }
    run(&mut connection, "SET kept value EX 1000", OK);
    for round in 0..ROUNDS {
        run(&mut connection, &format!("SET key{round} value PX 1"), OK);
        sleep(Duration::from_millis(2));
        run(&mut connection, "DBSIZE", ONE);
    }
}

#[test]
fn dbsize_follows_keys_that_are_added_and_removed() {
    let server = start_server();
    let mut connection = server.connect("");
    for round in 0..ROUNDS {
        run(
            &mut connection,
            &format!("SET key{round} value EX 1000"),
            OK,
        );
        let count = format!(":{}\r\n", round + 1);
        run(&mut connection, "DBSIZE", count.as_bytes());
    }
    for round in 1..ROUNDS {
        run(&mut connection, &format!("DEL key{round}"), ONE);
        let count = format!(":{}\r\n", ROUNDS - round);
        run(&mut connection, "DBSIZE", count.as_bytes());
    }
}

#[test]
fn dbsize_leaves_out_ended_keys_while_others_end() {
    let server = start_server();
    let mut connection = server.connect("");
    if is_valkey(&mut connection) {
        return;
    }
    run(&mut connection, "SELECT 1", OK);
    scope(|scope| {
        for writer in 0..3 {
            let mut connection = server.connect("");
            scope.spawn(move || {
                for round in 0..ROUNDS * 5 {
                    let line = format!("SET key{writer}:{round} value PX 1");
                    run(&mut connection, &line, OK);
                }
            });
        }
        run(&mut connection, "SET kept value EX 1000", OK);
        for round in 0..ROUNDS {
            run(&mut connection, &format!("SET key{round} value PX 1"), OK);
            sleep(Duration::from_millis(2));
            run(&mut connection, "DBSIZE", ONE);
        }
    });
}
