use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, set_many, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const KEYS: usize = 50_000;
const SIZE: usize = 1000;
const STARTED: &[u8] = b"+Background saving started\r\n";

fn information(connection: &mut Connection) -> String {
    connection.send(&request(&[b"INFO", b"persistence"]));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap()
}

fn wait_until_saved(connection: &mut Connection) -> String {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let shown = information(connection);
        if shown.contains("rdb_bgsave_in_progress:0\r\n") {
            return shown;
        }
        assert!(Instant::now() < deadline, "the saving does not end");
        sleep(PAUSE);
    }
}

#[test]
fn changes_made_during_a_save_count_as_not_saved() {
    let server = start_server();
    let mut connection = server.connect("");
    set_many(&mut connection, "key", 0..KEYS, SIZE);
    let change = request(&[b"SET", b"late", b"change"]);
    connection.send(&[request(&[b"BGSAVE"]), change].concat());
    connection.expect_reply(&[STARTED, OK].concat());
    let shown = wait_until_saved(&mut connection);
    assert!(shown.contains("rdb_last_bgsave_status:ok\r\n"), "{shown}");
    assert!(shown.contains("changes_since_last_save:1\r\n"), "{shown}");
}
