use std::io::{Read, Write};
use std::net::TcpStream;
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, request, start_cluster_with_replicas};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const WRITERS: usize = 4;
const ROUNDS: usize = 3;
const KEY: &[u8] = b"bar";
const SLOT: &str = "5061";

fn wait_until(mut is_met: impl FnMut() -> bool) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while !is_met() {
        assert!(Instant::now() < deadline, "it takes too long");
        sleep(PAUSE);
    }
}

fn has(connection: &mut Connection, words: &[&[u8]], wanted: &str) -> bool {
    connection.send(&request(words));
    let (reply, _) = connection.receive_for(PAUSE);
    String::from_utf8_lossy(&reply).contains(wanted)
}

fn ask_to_write(port: u16) -> Option<String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_nodelay(true).ok()?;
    loop {
        let mut reply = [0; 256];
        stream.write_all(&request(&[b"SET", KEY, b"old"])).ok()?;
        let length = stream.read(&mut reply).ok().filter(|length| *length > 0)?;
        let reply = String::from_utf8_lossy(&reply[..length]).into_owned();
        if !reply.starts_with("-CLUSTERDOWN") {
            return Some(reply);
        }
    }
}

fn write_until_answered(port: u16) -> String {
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        if let Some(reply) = ask_to_write(port) {
            return reply;
        }
        assert!(Instant::now() < deadline, "no write is answered");
    }
}

fn find_owner(pair: [&OwnServer; 2], value: &str) -> usize {
    let question: [&[u8]; 2] = [b"INFO", b"replication"];
    let mut found = None;
    wait_until(|| {
        let mut orders = [[0, 1], [1, 0]].into_iter();
        found = orders.find(|[owner, follower]| {
            let mut owner = pair[*owner].connect("owner: ");
            let mut follower = pair[*follower].connect("follower: ");
            has(&mut follower, &question, "master_link_status:up")
                && has(&mut owner, &[b"GET", KEY], value)
        });
        found.is_some()
    });
    found.unwrap()[0]
}

fn replace(pair: [&OwnServer; 2], others: &[OwnServer]) -> usize {
    let [old, new] = pair;
    let mut taker = new.connect("taker: ");
    old.kill();
    wait_until(|| has(&mut taker, &[b"SET", KEY, b"new"], "+OK"));
    let moved = format!("-MOVED {SLOT} 127.0.0.1:{}\r\n", new.port());
    for other in others {
        let mut other = other.connect("other: ");
        wait_until(|| has(&mut other, &[b"GET", KEY], &moved));
    }
    let mut value = "new";
    scope(|scope| {
        let writers = [(); WRITERS].map(|()| scope.spawn(|| write_until_answered(old.port())));
        old.start_again();
        for writer in writers {
            let reply = writer.join().unwrap();
            if reply != moved {
                assert_eq!(reply, "+OK\r\n");
                value = "old";
            }
        }
    });
    find_owner(pair, value)
}

#[test]
fn a_primary_that_was_replaced_while_it_was_down_loses_no_answered_write() {
    let servers = start_cluster_with_replicas(3, &[0]);
    let mut pair = [0, 3];
    for _ in 0..ROUNDS {
        let owner = replace(pair.map(|number| &servers[number]), &servers[1..3]);
        pair = [pair[owner], pair[1 - owner]];
    }
}
