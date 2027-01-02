use std::thread::scope;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const PONG: &[u8] = b"+PONG\r\n";

fn ask(connection: &mut Connection, lines: &[&str]) -> String {
    let requests = lines.iter().chain(&["PING"]).map(|line| {
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        request(&words)
    });
    connection.send(&requests.collect::<Vec<_>>().concat());
    let mut received = Vec::new();
    while !received.ends_with(PONG) {
        received.extend(connection.receive_exactly(1));
    }
    String::from_utf8_lossy(&received).into()
}

fn run_rounds(number: usize, end: Instant) -> usize {
    let mut rounds = 0;
    while Instant::now() < end {
        let server = start_server();
        let mut other = server.connect("other: ");
        let mut keeper = server.connect("keeper: ");
        ask(&mut keeper, &["HELLO 3"]);
        run(&mut keeper, "CLIENT TRACKING ON", OK);
        for round in 0..300 {
            for (before, read, change) in [
                ("RPUSH key a", "LLEN key", "LMOVE key other LEFT LEFT"),
                ("SADD key a", "SISMEMBER key a", "SMOVE key other a"),
                ("SET key 1", "GET key", "RENAME key new"),
                ("SET key 1", "GET key", "SET key 2"),
            ] {
                ask(&mut other, &["FLUSHALL", before]);
                keeper.expect_reply(b">2\r\n$10\r\ninvalidate\r\n_\r\n");
                let seen = ask(&mut keeper, &[read]);
                let changed = ask(&mut other, &[change]);
                let message: &[u8] = b">2\r\n$10\r\ninvalidate\r\n*1\r\n$3\r\nkey\r\n";
                let mut received = Vec::new();
                let start = Instant::now();
                while received.len() < message.len() && start.elapsed() < Duration::from_secs(4) {
                    received.extend(keeper.receive_for(Duration::from_millis(1)).0);
                }
                if received != message {
                    let info = ask(&mut other, &["INFO", "CLIENT LIST", "EXISTS key other"]);
                    let shown = info.lines().filter(|line| {
                        line.contains("tracking") || line.contains("id=") || line.starts_with(':')
                    });
                    let shown: Vec<_> = shown.collect();
                    let late = ask(&mut keeper, &["CLIENT TRACKINGINFO"]);
                    panic!(
                        "thread {number}, round {round}, {change}: {seen:?} {changed:?} \
                         received {:?}\n{shown:#?}\nlater {late:?}",
                        String::from_utf8_lossy(&received)
                    );
                }
                rounds += 1;
            }
        }
    }
    rounds
}

#[test]
fn messages_arrive() {
    let end = Instant::now() + Duration::from_secs(45);
    scope(|scope| {
        let threads: Vec<_> = (0..12).map(|number| scope.spawn(move || run_rounds(number, end))).collect();
        let rounds: usize = threads.into_iter().map(|thread| thread.join().unwrap()).sum();
        println!("rounds: {rounds}");
    });
}
