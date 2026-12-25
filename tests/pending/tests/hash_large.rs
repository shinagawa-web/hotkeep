use std::thread::scope;
use support::{Connection, bulk, exchange, hgetall, key, on_connections, request, run};

const FIELDS: usize = 100_000;
const BATCH: usize = 10_000;
const MB: usize = 1024 * 1024;

fn while_another_is_answered(exchanges: impl FnOnce(&mut Connection) + Send) {
    on_connections(2, |connections| {
        let [busy, other] = connections else {
            unreachable!()
        };
        scope(|scope| {
            let work = scope.spawn(|| exchanges(busy));
            loop {
                run(other, "PING", b"+PONG\r\n");
                if work.is_finished() {
                    break;
                }
            }
        });
    });
}

#[test]
fn many_fields() {
    let fields: Vec<_> = (0..FIELDS)
        .map(|number| (key("field", number), key("value", number)))
        .collect();
    while_another_is_answered(|connection| {
        for batch in fields.chunks(BATCH) {
            let mut words: Vec<&[u8]> = vec![b"HSET", b"large-fields"];
            words.extend(batch.iter().flat_map(|(field, value)| [&field[..], value]));
            exchange(connection, &request(&words), b":10000\r\n");
        }
        run(connection, "HLEN large-fields", b":100000\r\n");
        for batch in fields.chunks(BATCH) {
            let requests: Vec<_> = batch
                .iter()
                .map(|(field, _)| request(&[b"HGET", b"large-fields", field]))
                .collect();
            let replies: Vec<_> = batch.iter().map(|(_, value)| bulk(value)).collect();
            exchange(connection, &requests.concat(), &replies.concat());
        }
        hgetall(connection, b"large-fields", &fields);
        for batch in fields.chunks(BATCH) {
            let requests: Vec<_> = batch
                .iter()
                .map(|(field, _)| request(&[b"HDEL", b"large-fields", field]))
                .collect();
            exchange(connection, &requests.concat(), &b":1\r\n".repeat(BATCH));
        }
        run(connection, "HLEN large-fields", b":0\r\n");
        run(connection, "EXISTS large-fields", b":0\r\n");
    });
}

#[test]
fn a_value_of_10_megabytes() {
    let value: Vec<u8> = (0..=250).cycle().take(10 * MB).collect();
    let small = b"small".to_vec();
    while_another_is_answered(|connection| {
        let set = request(&[b"HSET", b"large-value", b"large", &value, b"other", &small]);
        exchange(connection, &set, b":2\r\n");
        let get = request(&[b"HGET", b"large-value", b"large"]);
        exchange(connection, &get, &bulk(&value));
        let fields = [("large", &value), ("other", &small)];
        hgetall(connection, b"large-value", &fields);
        run(connection, "HSET large-value large 1", b":0\r\n");
        run(connection, "HGET large-value large", b"$1\r\n1\r\n");
        run(connection, "HGET large-value other", b"$5\r\nsmall\r\n");
    });
}
