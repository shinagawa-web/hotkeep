use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{request, run, start_server};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(100);
const ROUNDS: usize = 8;
const SCRIPT: &[u8] = b"local sum = 0
    for number = 1, 30000000 do sum = sum + number end
    return 'done'";

fn end_beside_a_script() {
    let server = start_server();
    let [mut script, mut ending] = ["script: ", "ending: "].map(|name| server.connect(name));
    run(&mut ending, "PING", b"+PONG\r\n");
    script.send(&request(&[b"EVAL", SCRIPT, b"0"]));
    sleep(PAUSE);
    ending.send(&request(&[b"SHUTDOWN", b"NOSAVE"]));
    script.expect_reply_within(b"$4\r\ndone\r\n", LONGEST_WAIT);
    let deadline = Instant::now() + LONGEST_WAIT;
    while server.ended().is_none() {
        assert!(Instant::now() < deadline, "it takes too long");
        sleep(PAUSE);
    }
}

#[test]
fn the_reply_of_a_running_script_is_sent_before_the_end() {
    for _ in 0..ROUNDS {
        end_beside_a_script();
    }
}
