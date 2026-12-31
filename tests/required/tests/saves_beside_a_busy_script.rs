use std::time::{Duration, Instant};
use support::{OK, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const SCRIPT: &[u8] = b"redis.call('SET', KEYS[1], 'value') while true do end";
const BUSY: &str = "-BUSY Valkey is busy running a script. \
    You can only call SCRIPT KILL or SHUTDOWN NOSAVE.";

fn check(name: &[u8]) {
    let server = start_server();
    let mut connection = server.connect("saving: ");
    run(&mut connection, "CONFIG SET busy-reply-threshold 500", OK);
    let mut running = server.connect("running: ");
    running.send(&request(&[b"EVAL", SCRIPT, b"1", b"key"]));
    let deadline = Instant::now() + PATIENCE;
    loop {
        connection.send(&request(&[name]));
        let mut reply = connection.receive_exactly_within(1, PATIENCE);
        while !reply.ends_with(b"\r\n") {
            reply.extend(connection.receive_exactly(1));
        }
        let reply = String::from_utf8(reply).unwrap();
        if reply.trim_end() == BUSY {
            return;
        }
        assert!(Instant::now() < deadline, "the script is not busy: {reply}");
    }
}

#[test]
fn save_is_refused() {
    check(b"SAVE");
}

#[test]
fn bgsave_is_refused() {
    check(b"BGSAVE");
}
