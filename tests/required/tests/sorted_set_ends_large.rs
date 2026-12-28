use std::thread;
use std::time::Duration;
use support::{Connection, array, cpu_time, exchange, key, on_connection, request, run};

const MEMBERS: usize = 100_000;
const BATCH: usize = 10_000;
const ROUNDS: usize = 10_000;
const ROUNDS_IN_A_BATCH: usize = 500;
const TIME_LIMIT: Duration = Duration::from_secs(4);
const CLIENTS: usize = 20;
const TAKEN_AT_ONCE: usize = 10;

fn add(connection: &mut Connection, name: &[u8], count: usize) {
    let mixed: Vec<_> = (0..count).map(|number| number * 7919 % count).collect();
    for batch in mixed.chunks(BATCH) {
        let mut words = vec![b"ZADD".to_vec(), name.to_vec()];
        for number in batch {
            words.extend([number.to_string().into_bytes(), key("member", *number)]);
        }
        let words: Vec<_> = words.iter().map(Vec::as_slice).collect();
        exchange(connection, &request(&words), b":10000\r\n");
    }
}

fn pair(number: usize) -> Vec<u8> {
    array(&[key("member", number), number.to_string().into_bytes()])
}

fn line(text: &str) -> Vec<u8> {
    request(&text.split(' ').map(str::as_bytes).collect::<Vec<_>>())
}

#[test]
fn many_small_commands_on_a_large_set() {
    on_connection(|connection| {
        add(connection, b"ends-large", MEMBERS);
        let start = cpu_time();
        let rounds: Vec<_> = (0..ROUNDS).collect();
        for batch in rounds.chunks(ROUNDS_IN_A_BATCH) {
            let (mut requests, mut replies) = (Vec::new(), Vec::new());
            for round in batch {
                let (low, high) = (*round, MEMBERS - 1 - round);
                let middle = 40_000 + 2 * round;
                let found = 30_000 + round % 1000;
                for (command, reply) in [
                    ("ZPOPMIN ends-large".into(), pair(low)),
                    ("ZPOPMAX ends-large 1".into(), pair(high)),
                    (
                        format!("ZREVRANK ends-large member:{found}"),
                        format!(":{}\r\n", high - 1 - found - 2 * round).into_bytes(),
                    ),
                    (
                        format!("ZREVRANGEBYSCORE ends-large {} -inf LIMIT 1 2", found),
                        array(&[key("member", found - 1), key("member", found - 2)]),
                    ),
                    (
                        format!(
                            "ZREMRANGEBYRANK ends-large {} {}",
                            40_000 - low - 1,
                            40_000 - low
                        ),
                        b":2\r\n".to_vec(),
                    ),
                    (
                        format!("ZREVRANGEBYSCORE ends-large {} {}", middle + 2, middle),
                        array(&[key("member", middle + 2)]),
                    ),
                ] {
                    requests.extend(line(&command));
                    replies.extend(reply);
                }
            }
            exchange(connection, &requests, &replies);
            let time = cpu_time() - start;
            assert!(time < TIME_LIMIT, "the server worked for {time:?}");
        }
        println!("the server worked for {:?}", cpu_time() - start);
        let left: Vec<_> = (ROUNDS..40_000)
            .chain(40_000 + 2 * ROUNDS..MEMBERS - ROUNDS)
            .map(|number| key("member", number))
            .collect();
        run(connection, "ZRANGE ends-large 0 -1", &array(&left));
    });
}

#[test]
fn many_clients_take_every_member_once() {
    on_connection(|connection| add(connection, b"ends-shared", MEMBERS / 2));
    let turns = MEMBERS / 2 / CLIENTS / TAKEN_AT_ONCE;
    let take = move || {
        let mut taken = Vec::new();
        on_connection(|connection| {
            for _ in 0..turns {
                connection.send(&line("ZPOPMIN ends-shared").repeat(TAKEN_AT_ONCE));
                for _ in 0..TAKEN_AT_ONCE {
                    taken.push(read_member(connection));
                }
            }
        });
        taken
    };
    let clients: Vec<_> = (0..CLIENTS).map(|_| thread::spawn(take)).collect();
    let mut all = Vec::new();
    for client in clients {
        let taken = client.join().unwrap();
        assert!(taken.is_sorted(), "a client received members out of order");
        all.extend(taken);
    }
    all.sort();
    assert!(all.into_iter().eq(0..MEMBERS / 2));
    on_connection(|connection| {
        run(connection, "ZPOPMIN ends-shared", b"*0\r\n");
        run(connection, "EXISTS ends-shared", b":0\r\n");
    });
}

fn read_member(connection: &mut Connection) -> usize {
    let mut reply = connection.receive_exactly(pair(0).len());
    while reply.iter().filter(|byte| **byte == b'\n').count() < 5 || !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let text = str::from_utf8(&reply).unwrap();
    let number = text.trim_end().rsplit("\r\n").next().unwrap();
    let number = number.parse().unwrap();
    assert!(reply == pair(number), "received {text:?}");
    number
}
