use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{on_connection, request, run};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);

#[test]
fn setting_without_the_word_fields() {
    on_connection(|connection| {
        run(connection, "HSET no-word a 1", b":1\r\n");
        for command in ["HEXPIRE", "HPEXPIRE", "HEXPIREAT", "HPEXPIREAT"] {
            for words in ["NX NX NX", "EXTRA 1 a"] {
                let line = format!("{command} no-word 5000000 {words}");
                println!("{line}");
                let error = b"-ERR numfields should be greater than 0 and match the provided \
                    number of fields\r\n";
                run(connection, &line, error);
            }
        }
        run(connection, "HTTL no-word FIELDS 1 a", b"*1\r\n:-1\r\n");
    });
}

#[test]
fn sort_by_fields_with_an_expiry() {
    on_connection(|connection| {
        run(connection, "RPUSH sorted 1 2 3", b":3\r\n");
        for (key, weight) in [("sorted-1", 30), ("sorted-2", 20), ("sorted-3", 10)] {
            run(connection, &format!("HSET {key} w {weight}"), b":1\r\n");
        }
        let far = "HEXPIRE sorted-1 5000 FIELDS 1 w";
        run(connection, far, b"*1\r\n:1\r\n");
        let sort = "SORT sorted BY sorted-*->w GET # GET sorted-*->w";
        let all = b"*6\r\n$1\r\n3\r\n$2\r\n10\r\n$1\r\n2\r\n$2\r\n20\r\n$1\r\n1\r\n$2\r\n30\r\n";
        run(connection, sort, all);
        let near = "HPEXPIRE sorted-2 20 FIELDS 1 w";
        run(connection, near, b"*1\r\n:1\r\n");
        let start = Instant::now();
        loop {
            connection.send(&request(&[b"HEXISTS", b"sorted-2", b"w"]));
            if connection.receive_exactly(4) == b":0\r\n" {
                break;
            }
            assert!(start.elapsed() < LIMIT);
            sleep(PAUSE);
        }
        let left = b"*6\r\n$1\r\n2\r\n$-1\r\n$1\r\n3\r\n$2\r\n10\r\n$1\r\n1\r\n$2\r\n30\r\n";
        run(connection, sort, left);
    });
}
