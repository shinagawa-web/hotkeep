use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(200);
const READS: &[u8] = b"while true do end";
const WRITES: &[u8] = b"redis.call('SET', KEYS[1], 'value') while true do end";
const BUSY: &[u8] = b"-BUSY Valkey is busy running a script. \
    You can only call SCRIPT KILL or SHUTDOWN NOSAVE.\r\n";

fn start(script: &[u8], threshold: usize) -> (OwnServer, [Connection; 2]) {
    let server = start_server();
    let [mut ending, mut running] = ["ending: ", "running: "].map(|name| server.connect(name));
    let line = format!("CONFIG SET busy-reply-threshold {threshold}");
    run(&mut ending, &line, OK);
    running.send(&request(&[b"EVAL", script, b"1", b"key"]));
    sleep(PAUSE);
    (server, [ending, running])
}

fn receive_line(connection: &mut Connection) -> Vec<u8> {
    let mut line = connection.receive_exactly_within(1, PATIENCE);
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    line
}

fn wait_until_busy(connection: &mut Connection) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        connection.send(&request(&[b"ECHO", b"+"]));
        if receive_line(connection) == BUSY {
            return;
        }
        connection.expect_reply(b"+\r\n");
        assert!(Instant::now() < deadline, "the script is not busy");
    }
}

fn end(server: &OwnServer, connection: &mut Connection) {
    connection.send(&request(&[b"SHUTDOWN", b"NOSAVE"]));
    let deadline = Instant::now() + PATIENCE;
    while server.ended().is_none() {
        assert!(Instant::now() < deadline, "the server does not end");
        sleep(PAUSE);
    }
    assert!(server.ended().unwrap().success());
}

#[test]
fn only_an_end_without_saving_is_allowed() {
    for script in [READS, WRITES] {
        let (server, [mut ending, _running]) = start(script, 100);
        wait_until_busy(&mut ending);
        for line in [
            "SHUTDOWN",
            "SHUTDOWN SAVE",
            "SHUTDOWN NOW",
            "SHUTDOWN SAVE NOW FORCE",
        ] {
            run(&mut ending, line, BUSY);
        }
        run(
            &mut ending,
            "SHUTDOWN SAVE NOSAVE",
            b"-ERR syntax error\r\n",
        );
        let error = b"-ERR No shutdown in progress.\r\n";
        run(&mut ending, "SHUTDOWN ABORT", error);
        end(&server, &mut ending);
    }
}

#[test]
fn an_end_that_waits_for_a_script_is_refused_when_it_gets_busy() {
    for line in ["SHUTDOWN", "SHUTDOWN SAVE"] {
        let (server, [mut ending, _running]) = start(READS, 1500);
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        ending.send(&request(&words));
        ending.expect_reply_within(BUSY, PATIENCE);
        end(&server, &mut ending);
    }
}
