use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, bulk, request, run, start_server};

const ENDED: usize = 300;

/// The first server is paused before the keys end, so it does not remove them on the second.
fn start_replica_with_ended_keys(live: &[&str]) -> (OwnServer, OwnServer, Connection) {
    let (first, second) = (start_server(), start_server());
    let mut primary = first.connect("primary: ");
    let mut replica = second.connect("replica: ");
    let follow = format!("REPLICAOF 127.0.0.1 {}", first.port());
    run(&mut replica, &follow, OK);
    for key in live {
        run(&mut primary, &format!("SET {key} value"), OK);
    }
    for number in 0..ENDED {
        run(
            &mut primary,
            &format!("SET ended:{number} value PX 1500"),
            OK,
        );
    }
    let count = format!(":{}\r\n", ENDED + live.len());
    wait_for(&mut replica, "DBSIZE", count.as_bytes());
    first.pause();
    sleep(Duration::from_millis(1600));
    run(&mut replica, "DBSIZE", count.as_bytes());
    run(&mut replica, "GET ended:0", MISSING);
    (first, second, replica)
}

fn wait_for(connection: &mut Connection, line: &str, wanted: &[u8]) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        connection.send(&request(&words));
        let (reply, _) = connection.receive_for(Duration::from_millis(10));
        if reply == wanted {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{line}: {}",
            reply.escape_ascii()
        );
    }
}

#[test]
fn a_live_key_is_chosen_among_ended_keys() {
    let (_first, _second, mut replica) = start_replica_with_ended_keys(&["live"]);
    for _ in 0..100 {
        run(&mut replica, "RANDOMKEY", &bulk(b"live"));
    }
}

#[test]
fn an_ended_key_is_chosen_when_no_key_is_live() {
    let (_first, _second, mut replica) = start_replica_with_ended_keys(&[]);
    replica.send(&request(&[b"RANDOMKEY"]));
    let (reply, _) = replica.receive_for(Duration::from_millis(500));
    let reply = String::from_utf8_lossy(&reply);
    assert!(reply.contains("\r\nended:"), "{reply}");
}
