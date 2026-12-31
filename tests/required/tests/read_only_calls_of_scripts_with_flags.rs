use support::{exchange, on_connection, request};

const NOT_READ_ONLY: &[u8] =
    b"-ERR Can not execute a script with write flag using *_ro command.\r\n";

fn check(first_line: &str, reply: &[u8]) {
    println!("{first_line}");
    let script = format!("{first_line}return 1");
    on_connection(|connection| {
        let eval = request(&[b"EVAL_RO", script.as_bytes(), b"0"]);
        exchange(connection, &eval, reply);
        connection.send(&request(&[b"SCRIPT", b"LOAD", script.as_bytes()]));
        let hash = connection.receive_exactly(47)[5..45].to_vec();
        exchange(connection, &request(&[b"EVALSHA_RO", &hash, b"0"]), reply);
        let eval = request(&[b"EVAL", script.as_bytes(), b"0"]);
        exchange(connection, &eval, b":1\r\n");
    });
}

#[test]
fn flags_without_no_writes_are_refused() {
    check("#!lua\n", NOT_READ_ONLY);
    check("#!lua flags=allow-oom\n", NOT_READ_ONLY);
}

#[test]
fn no_flags_or_no_writes_run() {
    check("", b":1\r\n");
    check("#!lua flags=no-writes\n", b":1\r\n");
}
