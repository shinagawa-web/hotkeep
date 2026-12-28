use std::thread::scope;
use std::time::Duration;
use support::{
    Connection, array, bulk, cpu_time, exchange, expect_list, key, on_connection, on_connections,
    request, run,
};

const VALUES: usize = 100_000;
const BATCH: usize = 10_000;
const MB: usize = 1024 * 1024;
const PAIRS_LIMIT: Duration = Duration::from_secs(5);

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

fn push<'a>(
    connection: &mut Connection,
    command: &[u8],
    name: &[u8],
    values: impl Iterator<Item = &'a Vec<u8>>,
    length: usize,
) {
    let mut words = vec![command, name];
    words.extend(values.map(|value| &value[..]));
    let reply = format!(":{length}\r\n");
    exchange(connection, &request(&words), reply.as_bytes());
}

#[test]
fn many_values() {
    let values: Vec<_> = (0..VALUES).map(|number| key("value", number)).collect();
    let (front, back) = values.split_at(VALUES / 2);
    let name = b"large-values";
    while_another_is_answered(|connection| {
        let batches = front.rchunks(BATCH).zip(back.chunks(BATCH));
        for (number, (front, back)) in batches.enumerate() {
            let length = 2 * BATCH * number + BATCH;
            push(connection, b"LPUSH", name, front.iter().rev(), length);
            push(connection, b"RPUSH", name, back.iter(), length + BATCH);
        }
        run(connection, "LLEN large-values", b":100000\r\n");
        expect_list(connection, name, &values);
        let middle = array(&values[49_000..=51_000]);
        run(connection, "LRANGE large-values 49000 -49000", &middle);
        let (mut requests, mut replies) = (Vec::new(), Vec::new());
        for position in (0..VALUES).step_by(997) {
            let from_the_end = format!("-{}", VALUES - position);
            for position in [position.to_string(), from_the_end] {
                requests.extend(request(&[b"LINDEX", name, position.as_bytes()]));
            }
            replies.extend(bulk(&values[position]).repeat(2));
        }
        exchange(connection, &requests, &replies);
        run(connection, "LTRIM large-values 10000 -10001", b"+OK\r\n");
        run(connection, "LLEN large-values", b":80000\r\n");
        expect_list(connection, name, &values[10_000..90_000]);
        let popped = array(&values[10_000..40_000]);
        run(connection, "LPOP large-values 30000", &popped);
        run(connection, "LLEN large-values", b":50000\r\n");
        let popped = array(&values[40_000..90_000]);
        run(connection, "LPOP large-values 100000", &popped);
        run(connection, "EXISTS large-values", b":0\r\n");
    });
}

#[test]
fn pairs_at_the_front_of_a_long_list() {
    let values: Vec<_> = (0..VALUES).map(|number| key("value", number)).collect();
    let name = b"large-pairs";
    on_connection(|connection| {
        for (number, batch) in values.chunks(BATCH).enumerate() {
            let length = BATCH * (number + 1);
            push(connection, b"RPUSH", name, batch.iter(), length);
        }
        let start = cpu_time();
        let pop = request(&[b"LPOP", name]);
        let mut first = values[0].clone();
        for batch in values.chunks(BATCH) {
            let (mut requests, mut replies) = (Vec::new(), Vec::new());
            for value in batch {
                let next = [b"new ", &value[..]].concat();
                requests.extend_from_slice(&pop);
                requests.extend(request(&[b"LPUSH", name, &next]));
                replies.extend(bulk(&first));
                replies.extend(b":100000\r\n");
                first = next;
            }
            exchange(connection, &requests, &replies);
            let time = cpu_time() - start;
            assert!(time < PAIRS_LIMIT, "the server worked for {time:?}");
        }
        let left = [&[first], &values[1..]].concat();
        expect_list(connection, name, &left);
    });
}

#[test]
fn a_value_of_10_megabytes() {
    let value: Vec<u8> = (0..=250).cycle().take(10 * MB).collect();
    let name = b"large-value";
    while_another_is_answered(|connection| {
        run(connection, "RPUSH large-value a b", b":2\r\n");
        push(connection, b"LPUSH", name, [&value].into_iter(), 3);
        run(connection, "RPUSH large-value c", b":4\r\n");
        run(connection, "LINDEX large-value 0", &bulk(&value));
        expect_list(connection, name, &[&value[..], b"a", b"b", b"c"]);
        run(connection, "LPOP large-value", &bulk(&value));
        expect_list(connection, name, &["a", "b", "c"]);
    });
}
