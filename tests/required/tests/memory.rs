use std::thread::sleep;
use std::time::Duration;
use support::{on_connection, server_memory};

const PAIRS: usize = 600_000;
const BOUND: usize = 8;
const PAUSE: Duration = Duration::from_millis(200);

fn memory_when_it_stops_growing() -> usize {
    let mut memory = server_memory();
    loop {
        sleep(PAUSE);
        let before = memory;
        memory = server_memory();
        if memory <= before {
            return memory;
        }
    }
}

#[test]
fn many_empty_and_small_arguments() {
    let start = format!("*{}\r\n$3\r\nDEL\r\n", PAIRS * 2 + 2);
    let arguments = b"$0\r\n\r\n$1\r\nx\r\n".repeat(PAIRS);
    on_connection(|connection| {
        connection.send(start.as_bytes());
        let before = server_memory();
        connection.send(&arguments);
        let growth = memory_when_it_stops_growing().saturating_sub(before);
        assert!(
            growth <= arguments.len() * BOUND,
            "the memory grew by {growth} bytes for {} bytes sent",
            arguments.len()
        );
        connection.send(b"$4\r\nlast\r\n");
        connection.expect_reply(b":0\r\n");
    });
}
