use std::thread;

use support::{Connection, OK, connect, run};

const ROUNDS: usize = 100;
const KEYS: usize = 40;
const QUEUED: &[u8] = b"+QUEUED\r\n";
const LIMIT: &str = "CONFIG SET maxmemory 100000000";

fn exec(connection: &mut Connection, lines: &[&str]) {
    run(connection, "MULTI", OK);
    for line in lines {
        run(connection, line, QUEUED);
    }
    let replies = format!("*{}\r\n{}", lines.len(), "+OK\r\n".repeat(lines.len()));
    run(connection, "EXEC", replies.as_bytes());
}

fn exec_often(client: usize, lines: impl Fn(&str) -> Vec<String>) {
    let mut connection = connect("client: ");
    for round in 0..ROUNDS {
        let key = format!("key:{}", (round * 7 + client) % KEYS);
        let lines = lines(&key);
        let lines: Vec<_> = lines.iter().map(String::as_str).collect();
        exec(&mut connection, &lines);
    }
}

#[test]
fn transactions_change_the_limit_at_the_same_time() {
    thread::scope(|scope| {
        for client in 0..4 {
            scope.spawn(move || {
                exec_often(client, |key| vec![format!("SET {key} value"), LIMIT.into()])
            });
            scope.spawn(move || exec_often(client, |key| vec![format!("SET {key} other")]));
        }
    });
}
