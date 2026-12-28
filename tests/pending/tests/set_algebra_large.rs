use std::ops::Range;
use std::thread::scope;
use std::time::Duration;
use support::{
    Connection, cpu_time, exchange, expect_members, expect_set, on_connection, on_connections,
    request, run,
};

const MEMBERS: usize = 100_000;
const BATCH: usize = 10_000;
const REQUESTS: usize = 20_000;
const PART: usize = 1000;
const LIMIT: Duration = Duration::from_secs(10);

fn members(numbers: Range<usize>) -> Vec<Vec<u8>> {
    numbers
        .map(|number| format!("member:{number:06}").into_bytes())
        .collect()
}

fn add_all(connection: &mut Connection, key: &[u8], members: &[Vec<u8>]) {
    for batch in members.chunks(BATCH) {
        let mut words = vec![b"SADD", key];
        words.extend(batch.iter().map(|member| &member[..]));
        let reply = format!(":{}\r\n", batch.len());
        exchange(connection, &request(&words), reply.as_bytes());
    }
}

fn many_times(connection: &mut Connection, line: &str, reply: &[u8]) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let requests = request(&words).repeat(PART);
    let replies = reply.repeat(PART);
    let start = cpu_time();
    for _ in 0..REQUESTS / PART {
        exchange(connection, &requests, &replies);
        let time = cpu_time() - start;
        assert!(time < LIMIT, "the server worked for {time:?} on {line}");
    }
    println!("the server worked for {:?} on {line}", cpu_time() - start);
}

#[test]
fn a_small_set_with_a_large_one() {
    on_connection(|connection| {
        add_all(connection, b"few-large", &members(0..MEMBERS));
        add_all(connection, b"few-small", &members(MEMBERS - 1..MEMBERS + 9));
        let one = b"*1\r\n$13\r\nmember:099999\r\n";
        many_times(connection, "SINTER few-small few-large", one);
        many_times(connection, "SINTER few-large few-small", one);
        many_times(
            connection,
            "SINTERSTORE few-to few-large few-small",
            b":1\r\n",
        );
        expect_set(connection, b"few-to", &["member:099999"]);
    });
}

#[test]
fn another_client_is_answered_during_unions_of_large_sets() {
    let all = members(0..MEMBERS + MEMBERS / 2);
    on_connections(2, |connections| {
        let [busy, other] = connections else {
            unreachable!()
        };
        add_all(busy, b"union-a", &all[..MEMBERS]);
        add_all(busy, b"union-b", &all[MEMBERS / 2..]);
        scope(|scope| {
            let work = scope.spawn(|| {
                run(busy, "SUNIONSTORE union-to union-a union-b", b":150000\r\n");
                busy.send(&request(&[b"SUNION", b"union-b", b"union-a"]));
                expect_members(busy, b"*150000\r\n", &all);
                run(busy, "SINTERSTORE union-to union-a union-b", b":50000\r\n");
                expect_set(busy, b"union-to", &all[MEMBERS / 2..MEMBERS]);
                run(busy, "SDIFFSTORE union-to union-a union-b", b":50000\r\n");
                expect_set(busy, b"union-to", &all[..MEMBERS / 2]);
            });
            loop {
                run(other, "PING", b"+PONG\r\n");
                if work.is_finished() {
                    break;
                }
            }
        });
    });
}
