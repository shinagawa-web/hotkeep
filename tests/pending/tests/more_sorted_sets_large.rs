use std::time::Duration;
use support::{
    Connection, array, cpu_time, exchange, key, on_connection, on_connections, request, run,
};

const MEMBERS: usize = 100_000;
const BATCH: usize = 10_000;
const REMOVALS: usize = 30_000;
const REMOVALS_IN_A_BATCH: usize = 1_000;
const REMOVALS_LIMIT: Duration = Duration::from_secs(6);

fn members() -> Vec<Vec<u8>> {
    (0..MEMBERS).map(|number| key("member", number)).collect()
}

fn add(connection: &mut Connection, name: &[u8], members: &[Vec<u8>]) {
    let mixed: Vec<_> = (0..MEMBERS).map(|number| number * 7919 % MEMBERS).collect();
    for batch in mixed.chunks(BATCH) {
        let scores: Vec<_> = batch.iter().map(usize::to_string).collect();
        let mut words = vec![b"ZADD", name];
        for (number, score) in batch.iter().zip(&scores) {
            words.extend([score.as_bytes(), &members[*number]]);
        }
        exchange(connection, &request(&words), b":10000\r\n");
    }
}

#[test]
fn many_counts_and_small_removals() {
    let members = members();
    let name = b"zmore-large-removals";
    on_connection(|connection| {
        add(connection, name, &members);
        let start = cpu_time();
        let numbers: Vec<_> = (0..REMOVALS).collect();
        for batch in numbers.chunks(REMOVALS_IN_A_BATCH) {
            let (mut requests, mut replies) = (Vec::new(), Vec::new());
            for number in batch {
                let first = number * 7919 % REMOVALS * 3 + 3;
                let min = first.to_string();
                let max = format!("({}", first + 2);
                let left = MEMBERS - 2 - 2 * number;
                requests.extend(request(&[b"ZCOUNT", name, b"1", b"(99999"]));
                requests.extend(request(&[
                    b"ZREMRANGEBYSCORE",
                    name,
                    min.as_bytes(),
                    max.as_bytes(),
                ]));
                replies.extend(format!(":{left}\r\n:2\r\n").into_bytes());
            }
            exchange(connection, &requests, &replies);
            let time = cpu_time() - start;
            assert!(time < REMOVALS_LIMIT, "the server worked for {time:?}");
        }
        println!("the server worked for {:?}", cpu_time() - start);
        let left: Vec<_> = (0..MEMBERS)
            .rev()
            .filter(|number| *number < 3 || *number >= 3 * REMOVALS + 3 || number % 3 == 2)
            .map(|number| &members[number])
            .collect();
        run(
            connection,
            "ZREVRANGE zmore-large-removals 0 -1",
            &array(&left),
        );
    });
}

#[test]
fn one_removal_of_nearly_all_members() {
    let members = members();
    on_connections(2, |connections| {
        let [busy, other] = connections else {
            unreachable!()
        };
        add(busy, b"zmore-large-nearly", &members);
        busy.send(&request(&[
            b"ZREMRANGEBYSCORE",
            b"zmore-large-nearly",
            b"(1",
            b"99997",
        ]));
        run(other, "PING", b"+PONG\r\n");
        busy.expect_reply(b":99996\r\n");
        let left = array(&[&members[99_999], &members[99_998], &members[1], &members[0]]);
        run(other, "ZREVRANGE zmore-large-nearly 0 -1", &left);
        run(other, "ZCOUNT zmore-large-nearly 1 99998", b":2\r\n");
        run(busy, "ZCARD zmore-large-nearly", b":4\r\n");
    });
}
