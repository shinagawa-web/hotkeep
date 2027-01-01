use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, set_many, start_server};

const PATIENCE: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);
const KEYS: usize = 30_000;
const SIZE: usize = 500;
const ROUNDS: u64 = 12;
const DECLARED: &[u8] = b"redis.call('GET', KEYS[1]) while true do end";
const UNDECLARED: &[u8] = b"redis.call('GET', 'key:1') while true do end";
const STARTED: &str = "+Background saving started";
const BUSY: &str = "-BUSY Valkey is busy running a script. \
    You can only call SCRIPT KILL or SHUTDOWN NOSAVE.";

fn connect(server: &OwnServer) -> [Connection; 3] {
    ["saving: ", "script: ", "other: "].map(|name| server.connect(name))
}

fn receive_line(connection: &mut Connection) -> String {
    let mut line = connection.receive_exactly_within(1, PATIENCE);
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn is_saving(connection: &mut Connection) -> bool {
    connection.send(&request(&[b"INFO", b"persistence"]));
    let length = receive_line(connection)[1..].parse::<usize>().unwrap();
    let text = connection.receive_exactly(length + 2);
    let text = String::from_utf8(text).unwrap();
    text.contains("rdb_bgsave_in_progress:1")
}

fn stop(script: &mut Connection, other: &mut Connection) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        other.send(&request(&[b"SCRIPT", b"KILL"]));
        let reply = receive_line(other);
        if reply == "+OK" {
            break;
        }
        assert!(Instant::now() < deadline, "not stopped: {reply}");
        sleep(PAUSE);
    }
    let reply = receive_line(script);
    assert!(reply.starts_with("-ERR"), "{reply}");
    while is_saving(other) {
        assert!(Instant::now() < deadline, "the save does not end");
        sleep(PAUSE);
    }
}

#[test]
fn bgsave_is_answered_when_a_script_starts_during_it() {
    let server = start_server();
    let [mut saving, mut script, mut other] = connect(&server);
    run(&mut other, "CONFIG SET busy-reply-threshold 100", OK);
    set_many(&mut other, "key", 0..KEYS, SIZE);
    for round in 0..ROUNDS {
        let key = format!("key:{round}");
        saving.send(&request(&[b"BGSAVE"]));
        sleep(Duration::from_millis(round));
        script.send(&request(&[b"EVAL", DECLARED, b"1", key.as_bytes()]));
        let reply = receive_line(&mut saving);
        assert!([STARTED, BUSY].contains(&&*reply), "{reply}");
        stop(&mut script, &mut other);
    }
}

#[test]
fn bgsave_is_refused_when_it_came_before_the_script_was_busy() {
    let server = start_server();
    let [mut saving, mut script, mut other] = connect(&server);
    run(&mut other, "CONFIG SET busy-reply-threshold 1000", OK);
    for _ in 0..3 {
        script.send(&request(&[b"EVAL", UNDECLARED, b"0"]));
        sleep(Duration::from_millis(200));
        saving.send(&request(&[b"BGSAVE"]));
        assert_eq!(receive_line(&mut saving), BUSY);
        stop(&mut script, &mut other);
    }
}
