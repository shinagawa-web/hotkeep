use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const ROUNDS: usize = 60;
const PAUSE: Duration = Duration::from_millis(20);
const PATIENCE: Duration = Duration::from_secs(20);
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";

fn has_hot_keys(connection: &mut Connection) -> bool {
    connection.send(&request(&[b"HOTKEYS", b"GET"]));
    let (reply, _) = connection.receive_for(PAUSE);
    assert!(reply.starts_with(b"*"));
    reply != b"*0\r\n"
}

#[test]
fn keys_of_reads_with_wrong_options_are_not_hot() {
    let server = start_server();
    let mut connection = server.connect("");
    let line = "CONFIG SET hotkeys-top-k 16 hotkeys-sampling-percentage 100";
    run(&mut connection, line, OK);
    for _ in 0..ROUNDS {
        for line in [
            "XREAD COUNT STREAMS STREAMS a 0",
            "XREADGROUP GROUP g c COUNT x STREAMS a >",
        ] {
            run(&mut connection, line, NOT_A_NUMBER);
        }
        assert!(!has_hot_keys(&mut connection), "a wrong read was counted");
    }
    let deadline = Instant::now() + PATIENCE;
    while !has_hot_keys(&mut connection) {
        assert!(Instant::now() < deadline, "no hot keys were reported");
        run(&mut connection, "XREAD COUNT 1 STREAMS a 0", b"*-1\r\n");
        sleep(PAUSE);
    }
}
