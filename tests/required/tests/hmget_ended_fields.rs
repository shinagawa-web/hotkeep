use std::thread::sleep;
use std::time::Duration;
use support::{OK, exchange, request, run, start_server_with};

const ENDED: Duration = Duration::from_millis(50);

fn check(count: usize) {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let mut connection = server.connect("");
    run(&mut connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    let names: Vec<_> = (0..count).map(|field| format!("f{field}")).collect();
    let mut words = vec!["HSET", "hash"];
    words.extend(names.iter().flat_map(|name| [name.as_str(), "1"]));
    let words: Vec<_> = words.into_iter().map(str::as_bytes).collect();
    let added = format!(":{count}\r\n");
    exchange(&mut connection, &request(&words), added.as_bytes());
    let line = "HPEXPIRE hash 1 FIELDS 1 f1";
    run(&mut connection, line, b"*1\r\n:1\r\n");
    sleep(ENDED);
    run(&mut connection, "HMGET hash f1", b"*1\r\n$-1\r\n");
    let reply = b"*4\r\n$1\r\n1\r\n$-1\r\n$1\r\n1\r\n$-1\r\n";
    run(&mut connection, "HMGET hash f0 f1 f2 none", reply);
}

#[test]
fn a_small_hash_does_not_show_a_field_that_ended() {
    check(3);
}

#[test]
fn a_large_hash_does_not_show_a_field_that_ended() {
    check(300);
}
