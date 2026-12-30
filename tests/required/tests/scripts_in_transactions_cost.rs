use std::time::Duration;
use support::{Connection, OK, cpu_time, on_connection, request, run};

const TRANSACTIONS: usize = 1000;
const TOGETHER: usize = 100;
const DATABASES: usize = 16;

fn cost(connection: &mut Connection, script: &str) -> Duration {
    let words: [&[u8]; 5] = [b"EVAL", script.as_bytes(), b"1", b"cost:n", b"cost:"];
    let sent = [request(&[b"MULTI"]), request(&words), request(&[b"EXEC"])].concat();
    let before = cpu_time();
    for _ in 0..TRANSACTIONS / TOGETHER {
        connection.send(&sent.repeat(TOGETHER));
        connection.expect_reply(&b"+OK\r\n+QUEUED\r\n*1\r\n:1\r\n".repeat(TOGETHER));
    }
    cpu_time() - before
}

#[test]
fn scripts_in_transactions_cost_the_same_with_many_databases() {
    on_connection(|connection| {
        for database in (0..DATABASES).rev() {
            run(connection, &format!("SELECT {database}"), OK);
            run(connection, "SET cost:n 1", OK);
        }
        let named = cost(connection, "return redis.call('STRLEN', KEYS[1])");
        for script in [
            "local key = KEYS[1] return redis.call('EXISTS', key)",
            "return redis.call('EXISTS', ARGV[1] .. 'n')",
            "return redis.call('DEL', KEYS[1]) + redis.call('APPEND', KEYS[1], '1') - 1",
        ] {
            let other = cost(connection, script);
            let most = named * 5 + Duration::from_millis(200);
            assert!(
                other < most,
                "{script}: {other:?}, with a named key {named:?}"
            );
        }
    });
}
