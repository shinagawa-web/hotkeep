use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{connect, cpu_time, exchange, limit_open_files, on_connection};

const OPEN_FILES: usize = 256;
const LIMIT: Duration = Duration::from_secs(5);
const LITTLE: Duration = Duration::from_millis(200);
const PING: &[u8] = b"*1\r\n$4\r\nPING\r\n";
const PONG: &[u8] = b"+PONG\r\n";

#[test]
fn more_connections_than_open_files() {
    limit_open_files(OPEN_FILES);
    on_connection(|first| {
        exchange(first, PING, PONG);
        let mut others: Vec<_> = (0..OPEN_FILES).map(|_| connect("")).collect();
        assert!(
            !others[OPEN_FILES - 1].is_answered(),
            "the server took more connections than it can open files"
        );
        sleep(Duration::from_millis(500));

        let before = cpu_time();
        sleep(Duration::from_secs(1));
        let used = cpu_time() - before;
        println!("the server used {used:?} of CPU time in a second");
        assert!(used < LITTLE, "the server used {used:?} of CPU time");
        exchange(first, PING, PONG);

        drop(others);
        let deadline = Instant::now() + LIMIT;
        while !connect("").is_answered() {
            assert!(
                Instant::now() < deadline,
                "no new connection is answered after the others closed"
            );
        }
        exchange(first, PING, PONG);
    });
}
