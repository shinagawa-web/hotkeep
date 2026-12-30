use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{OwnServer, start_server};

const WRITERS: usize = 4;
const ROUNDS: usize = 10;
const TIMEOUT: Duration = Duration::from_secs(5);

fn connect(server: &OwnServer) -> BufReader<TcpStream> {
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port())).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    stream.set_nodelay(true).unwrap();
    BufReader::new(stream)
}

fn ask(connection: &mut BufReader<TcpStream>, line: &str) -> String {
    let request = format!("{line}\r\n");
    connection.get_mut().write_all(request.as_bytes()).unwrap();
    let mut reply = String::new();
    connection.read_line(&mut reply).unwrap();
    reply.trim_end().to_string()
}

fn count(server: &OwnServer, key: &str) -> i64 {
    let reply = ask(&mut connect(server), &format!("INCRBY {key} 0"));
    reply.strip_prefix(':').unwrap().parse().unwrap()
}

#[test]
fn a_key_moves_while_it_is_written_to() {
    let (source, target) = (start_server(), start_server());
    for round in 0..ROUNDS {
        let key = format!("busy:{round}");
        let (is_done, written) = (AtomicBool::new(false), AtomicI64::new(0));
        let reply = scope(|scope| {
            for _ in 0..WRITERS {
                scope.spawn(|| {
                    let mut connection = connect(&source);
                    while !is_done.load(Ordering::Relaxed) {
                        let reply = ask(&mut connection, &format!("INCR {key}"));
                        assert!(reply.starts_with(':'), "{reply}");
                        written.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
            let deadline = Instant::now() + TIMEOUT;
            while written.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
                sleep(Duration::from_millis(1));
            }
            sleep(Duration::from_millis(50));
            let port = target.port();
            let line = format!("MIGRATE 127.0.0.1 {port} {key} 0 5000");
            let reply = ask(&mut connect(&source), &line);
            is_done.store(true, Ordering::Relaxed);
            reply
        });
        assert_eq!(reply, "+OK", "round {round}");
        // Writes after the move start a new count at the source.
        let left = count(&source, &key) + count(&target, &key);
        assert_eq!(left, written.into_inner(), "round {round}");
    }
}
