use std::thread::scope;
use support::{Connection, OK, on_connections, request, run};

const CLIENTS: usize = 20;
const ROUNDS: usize = 100;
const TOTAL: usize = CLIENTS * ROUNDS;

fn command(line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    request(&words)
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn read_number(connection: &mut Connection) -> usize {
    assert!(read_line(connection).starts_with('$'));
    read_line(connection).parse().unwrap()
}

fn watch_and_read(connection: &mut Connection, keys: &[&str]) -> Vec<usize> {
    let mut requests = command(&format!("WATCH {}", keys.join(" ")));
    for key in keys {
        requests.extend(command(&format!("GET {key}")));
    }
    connection.send(&requests);
    connection.expect_reply(OK);
    keys.iter().map(|_| read_number(connection)).collect()
}

fn write(connection: &mut Connection, keys: &[&str], values: &[usize]) -> bool {
    let mut requests = command("MULTI");
    for (key, value) in keys.iter().zip(values) {
        requests.extend(command(&format!("SET {key} {value}")));
    }
    requests.extend(command("EXEC"));
    connection.send(&requests);
    connection.expect_reply(OK);
    connection.expect_reply(&b"+QUEUED\r\n".repeat(keys.len()));
    let reply = read_line(connection);
    if reply == "*-1" {
        return false;
    }
    assert_eq!(reply, format!("*{}", keys.len()));
    connection.expect_reply(&OK.repeat(keys.len()));
    true
}

fn change_together(keys: &[&str], start: &[usize], change: fn(&mut [usize])) -> Vec<usize> {
    let mut end = Vec::new();
    on_connections(CLIENTS, |connections| {
        for (key, value) in keys.iter().zip(start) {
            run(&mut connections[0], &format!("SET {key} {value}"), OK);
        }
        scope(|scope| {
            for connection in connections.iter_mut() {
                scope.spawn(move || {
                    for _ in 0..ROUNDS {
                        loop {
                            let mut values = watch_and_read(connection, keys);
                            change(&mut values);
                            if write(connection, keys, &values) {
                                break;
                            }
                        }
                    }
                });
            }
        });
        end = watch_and_read(&mut connections[0], keys);
    });
    end
}

#[test]
fn no_addition_is_lost() {
    let end = change_together(&["counter"], &[0], |values| values[0] += 1);
    assert_eq!(end, [TOTAL]);
}

#[test]
fn two_keys_keep_their_sum() {
    let end = change_together(&["from", "to"], &[TOTAL, 0], |values| {
        values[0] -= 1;
        values[1] += 1;
    });
    assert_eq!(end, [0, TOTAL]);
}
