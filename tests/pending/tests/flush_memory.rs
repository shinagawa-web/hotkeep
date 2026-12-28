use support::{Connection, OK, exchange, on_connection, request, run, server_memory, set_many};

const FORMS: [&str; 4] = ["FLUSHALL", "FLUSHDB ASYNC", "FLUSHALL SYNC", "FLUSHDB"];
const STRINGS: usize = 5000;
const SIZE: usize = 1000;
const KEYS: usize = 500;
const ITEMS: usize = 40;

fn fill(connection: &mut Connection, round: usize) {
    set_many(connection, &format!("string-{round}"), 0..STRINGS, SIZE);
    let items: Vec<_> = (0..ITEMS).map(|n| format!("{n:0100}")).collect();
    for kind in ["HSET", "RPUSH", "SADD", "ZADD"] {
        for number in 0..KEYS {
            let key = format!("{kind}-{round}-{number}");
            let mut words = vec![kind.as_bytes(), key.as_bytes()];
            for item in &items {
                match kind {
                    "HSET" => words.extend([item.as_bytes(), b"1"]),
                    "ZADD" => words.extend([b"1", item.as_bytes()]),
                    _ => words.push(item.as_bytes()),
                }
            }
            let reply = format!(":{ITEMS}\r\n");
            exchange(connection, &request(&words), reply.as_bytes());
        }
    }
}

#[test]
fn removed_keys_free_their_memory() {
    on_connection(|connection| {
        let before = server_memory();
        fill(connection, 0);
        let first = server_memory() - before;
        for (number, form) in FORMS.into_iter().enumerate() {
            for round in [2 * number + 1, 2 * number + 2] {
                run(connection, form, OK);
                fill(connection, round);
            }
            let growth = server_memory().saturating_sub(before);
            println!("{form}: the memory grew by {growth} bytes in all");
            assert!(
                growth < first * 5 / 2,
                "the memory grew by {growth} bytes, and by {first} before {form}"
            );
        }
    });
}
