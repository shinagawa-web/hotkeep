use std::thread::scope;
use std::time::Duration;
use support::{
    Connection, array, bulk, cpu_time, exchange, key, on_connection, on_connections, request, run,
};

const MEMBERS: usize = 100_000;
const BATCH: usize = 10_000;
const CHANGES: usize = 50_000;
const CHANGES_IN_A_BATCH: usize = 5_000;
const MB: usize = 1024 * 1024;
const CHANGES_LIMIT: Duration = Duration::from_secs(15);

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
fn many_members() {
    let members = members();
    let name = b"zlarge-members";
    while_another_is_answered(|connection| {
        add(connection, name, &members);
        run(connection, "ZCARD zlarge-members", b":100000\r\n");
        run(connection, "ZRANGE zlarge-members 0 -1", &array(&members));
        let middle = array(&members[49_000..=51_000]);
        for line in [
            "ZRANGE zlarge-members 49000 -49000",
            "ZRANGEBYSCORE zlarge-members 49000 (51001",
            "ZRANGEBYSCORE zlarge-members 40000 inf LIMIT 9000 2001",
        ] {
            run(connection, line, &middle);
        }
        let (mut requests, mut replies) = (Vec::new(), Vec::new());
        for (number, member) in members.iter().enumerate().step_by(997) {
            requests.extend(request(&[b"ZRANK", name, member]));
            requests.extend(request(&[b"ZSCORE", name, member]));
            replies.extend(format!(":{number}\r\n").into_bytes());
            replies.extend(bulk(number.to_string().as_bytes()));
        }
        exchange(connection, &requests, &replies);
        for batch in members[..90_000].chunks(BATCH) {
            let mut words = vec![b"ZREM", &name[..]];
            words.extend(batch.iter().map(|member| &member[..]));
            exchange(connection, &request(&words), b":10000\r\n");
        }
        let left = array(&members[90_000..]);
        run(connection, "ZRANGE zlarge-members 0 -1", &left);
        run(connection, "DEL zlarge-members", b":1\r\n");
    });
}

#[test]
fn many_changes_of_a_large_sorted_set() {
    let members = members();
    let name = b"zlarge-changes";
    on_connection(|connection| {
        add(connection, name, &members);
        let start = cpu_time();
        let numbers: Vec<_> = (0..CHANGES).collect();
        for batch in numbers.chunks(CHANGES_IN_A_BATCH) {
            let (mut requests, mut replies) = (Vec::new(), Vec::new());
            for number in batch {
                let middle = &members[(number + 1 + MEMBERS / 2) % MEMBERS];
                requests.extend(request(&[b"ZINCRBY", name, b"100000", &members[*number]]));
                requests.extend(request(&[b"ZRANK", name, middle]));
                requests.extend(request(&[b"ZRANGE", name, b"50000", b"50000"]));
                replies.extend(bulk((number + MEMBERS).to_string().as_bytes()));
                replies.extend(b":50000\r\n");
                replies.extend(array(&[middle]));
            }
            exchange(connection, &requests, &replies);
            let time = cpu_time() - start;
            assert!(time < CHANGES_LIMIT, "the server worked for {time:?}");
        }
        println!("the server worked for {:?}", cpu_time() - start);
        let order = [&members[CHANGES..], &members[..CHANGES]].concat();
        run(connection, "ZRANGE zlarge-changes 0 -1", &array(&order));
    });
}

#[test]
fn a_member_of_10_megabytes() {
    let member: Vec<u8> = (0..=250).cycle().take(10 * MB).collect();
    let name = b"zlarge-member";
    while_another_is_answered(|connection| {
        run(connection, "ZADD zlarge-member 1 a 3 b", b":2\r\n");
        let words: [(&[&[u8]], &[u8]); 5] = [
            (&[b"ZADD", name, b"2", &member], b":1\r\n"),
            (&[b"ZSCORE", name, &member], b"$1\r\n2\r\n"),
            (&[b"ZRANK", name, &member], b":1\r\n"),
            (&[b"ZINCRBY", name, b"2", &member], b"$1\r\n4\r\n"),
            (&[b"ZRANK", name, &member], b":2\r\n"),
        ];
        for (words, reply) in words {
            exchange(connection, &request(words), reply);
        }
        let everything = array(&[b"a", b"b", &member[..]]);
        run(connection, "ZRANGE zlarge-member 0 -1", &everything);
        let zrem = request(&[b"ZREM", name, &member]);
        exchange(connection, &zrem, b":1\r\n");
        run(connection, "ZCARD zlarge-member", b":2\r\n");
    });
}
