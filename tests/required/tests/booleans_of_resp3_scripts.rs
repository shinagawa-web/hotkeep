use support::{Connection, exchange, on_connection, request};

const BOTH: &str = "return {true, false, {true}}";

fn hello_3(connection: &mut Connection) {
    connection.send(&[request(&[b"HELLO", b"3"]), request(&[b"PING"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(b"+PONG\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
}

fn check(connection: &mut Connection, script: &str, reply: &[u8]) {
    println!("{script}");
    exchange(
        connection,
        &request(&[b"EVAL", script.as_bytes(), b"0"]),
        reply,
    );
}

#[test]
fn numbers_for_a_resp2_client() {
    on_connection(|connection| {
        let script = format!("redis.setresp(3) {BOTH}");
        check(connection, &script, b"*3\r\n:1\r\n:0\r\n*1\r\n:1\r\n");
        check(connection, "redis.setresp(3) return false", b":0\r\n");
        check(connection, "redis.setresp(3) return nil", b"$-1\r\n");
        check(connection, BOTH, b"*3\r\n:1\r\n$-1\r\n*1\r\n:1\r\n");
    });
}

#[test]
fn booleans_for_a_resp3_client() {
    on_connection(|connection| {
        hello_3(connection);
        let script = format!("redis.setresp(3) {BOTH}");
        check(connection, &script, b"*3\r\n#t\r\n#f\r\n*1\r\n#t\r\n");
        check(connection, "redis.setresp(3) return nil", b"_\r\n");
        let script = format!("redis.setresp(3) redis.setresp(2) {BOTH}");
        check(connection, &script, b"*3\r\n:1\r\n_\r\n*1\r\n:1\r\n");
        check(connection, BOTH, b"*3\r\n:1\r\n_\r\n*1\r\n:1\r\n");
    });
}
