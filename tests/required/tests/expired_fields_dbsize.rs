use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, on_connection, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);

fn wait_for_dbsize(connection: &mut Connection, wanted: &[u8]) {
    let start = Instant::now();
    loop {
        connection.send(b"*1\r\n$6\r\nDBSIZE\r\n");
        if connection.receive_exactly(4) == wanted {
            return;
        }
        assert!(start.elapsed() < LIMIT, "expired hashes are still counted");
        sleep(PAUSE);
    }
}

#[test]
fn dbsize_counts_no_key_whose_fields_have_expired() {
    on_connection(|connection| {
        run(connection, "HSET stays a 1 b 2", b":2\r\n");
        run(connection, "HPEXPIRE stays 20 FIELDS 1 a", b"*1\r\n:1\r\n");
        for number in 0..5 {
            run(connection, &format!("HSET goes:{number} a 1"), b":1\r\n");
            let line = format!("HPEXPIRE goes:{number} 20 FIELDS 1 a");
            run(connection, &line, b"*1\r\n:1\r\n");
        }
        wait_for_dbsize(connection, b":1\r\n");
        run(connection, "EXISTS stays", b":1\r\n");
    });
}

#[test]
fn a_hash_nobody_reads_ends_with_its_last_field() {
    let server = start_server();
    let mut connection = server.connect("");
    for number in 0..5 {
        let line = format!("HSET left:{number} a 1");
        run(&mut connection, &line, b":1\r\n");
        let line = format!("HPEXPIRE left:{number} 20 FIELDS 1 a");
        run(&mut connection, &line, b"*1\r\n:1\r\n");
    }
    wait_for_dbsize(&mut connection, b":0\r\n");
}
