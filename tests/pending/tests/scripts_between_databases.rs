use std::thread::sleep;
use std::time::Duration;

use support::{Connection, OK, on_connections, request, run};

const START: Duration = Duration::from_millis(300);
const QUEUED: &[u8] = b"+QUEUED\r\n";
const HOLDING: &str = "local stop = os.clock() + ARGV[1] \
    while os.clock() < stop do end \
    return redis.call('EXISTS', KEYS[1])";
const CHANGING: &str = "redis.call('SELECT', 1) return redis.call('INCR', KEYS[1])";

fn send(connection: &mut Connection, words: &[&str]) {
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    connection.send(&request(&words));
}

#[test]
fn a_script_in_a_transaction_waits_for_a_key_of_another_database() {
    on_connections(2, |connections| {
        let [connection, other] = connections else {
            unreachable!()
        };
        run(other, "SELECT 1", OK);
        run(other, "SET held 1", OK);
        send(other, &["EVAL", HOLDING, "1", "held", "0"]);
        other.expect_reply(b":1\r\n");
        run(connection, "MULTI", OK);
        send(connection, &["EVAL", CHANGING, "1", "held"]);
        connection.expect_reply(QUEUED);
        send(other, &["EVAL", HOLDING, "1", "held", "1.5"]);
        sleep(START);
        run(connection, "EXEC", b"*1\r\n:2\r\n");
        other.expect_reply(b":1\r\n");
    });
}
