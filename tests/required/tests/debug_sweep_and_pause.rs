use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, start_server_with};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);

fn start() -> OwnServer {
    start_server_with(&["--enable-debug-command", "yes"], &[])
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let end = b"the end of the reply";
    let echo = bulk(end);
    connection.send(&[request(&words), request(&[b"ECHO", end])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(&echo) {
        reply.extend(connection.receive_exactly(1));
    }
    reply.truncate(reply.len() - echo.len());
    String::from_utf8(reply).unwrap()
}

fn wait_for(connection: &mut Connection, line: &str, text: &str) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let reply = ask(connection, line);
        if reply.contains(text) {
            return;
        }
        assert!(Instant::now() < deadline, "{line}: {reply}");
        sleep(PAUSE);
    }
}

fn track(server: &OwnServer, keys: &[&str]) -> Connection {
    let mut client = server.connect("tracking: ");
    ask(&mut client, "HELLO 3");
    run(&mut client, "CLIENT TRACKING ON", OK);
    for key in keys {
        ask(&mut client, &format!("GET {key}"));
    }
    client
}

#[test]
fn a_sweep_forgets_only_clients_that_are_gone() {
    let server = start();
    let mut connection = server.connect("");
    let _kept = track(&server, &["a", "b"]);
    let gone = track(&server, &["b", "c"]);
    let info = ask(&mut connection, "INFO stats");
    assert!(info.contains("tracking_total_items:4\r\n"), "{info}");
    drop(gone);
    wait_for(&mut connection, "INFO clients", "tracking_clients:1\r\n");
    run(&mut connection, "DEBUG SWEEP-TRACKING-TABLE", OK);
    let info = ask(&mut connection, "INFO stats");
    assert!(info.contains("tracking_total_items:2\r\n"), "{info}");
    assert!(info.contains("tracking_total_keys:2\r\n"), "{info}");
}

#[test]
fn ended_keys_stay_while_the_work_by_itself_is_paused() {
    let server = start();
    let mut connection = server.connect("");
    run(&mut connection, "DEBUG PAUSE-CRON 1", OK);
    sleep(Duration::from_millis(300));
    run(&mut connection, "SET key 1 PX 50", OK);
    sleep(Duration::from_millis(700));
    let info = ask(&mut connection, "INFO stats");
    assert!(info.contains("\r\nexpired_keys:0\r\n"), "{info}");
    run(&mut connection, "DEBUG PAUSE-CRON 0", OK);
    wait_for(&mut connection, "INFO stats", "\r\nexpired_keys:1\r\n");
}
