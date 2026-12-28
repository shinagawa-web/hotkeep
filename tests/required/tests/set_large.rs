use std::ops::Range;
use std::thread::scope;
use std::time::Duration;
use support::{
    Connection, bulk, cpu_time, exchange, expect_members, expect_set, on_connection,
    on_connections, request, run,
};

const MEMBERS: usize = 100_000;
const BATCH: usize = 10_000;
const MB: usize = 1024 * 1024;
const POPS_LIMIT: Duration = Duration::from_secs(15);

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

fn members(numbers: Range<usize>) -> Vec<Vec<u8>> {
    numbers
        .map(|number| format!("member:{number:06}").into_bytes())
        .collect()
}

fn add_all(connection: &mut Connection, key: &[u8], members: &[Vec<u8>]) {
    for batch in members.chunks(BATCH) {
        let mut words = vec![b"SADD", key];
        words.extend(batch.iter().map(|member| &member[..]));
        let request = request(&words);
        exchange(connection, &request, format!(":{BATCH}\r\n").as_bytes());
        exchange(connection, &request, b":0\r\n");
    }
}

fn receive(connection: &mut Connection, count: usize) -> Vec<Vec<u8>> {
    let length = bulk(b"member:000000").len();
    let replies = connection.receive_exactly(count * length);
    replies.chunks(length).map(<[u8]>::to_vec).collect()
}

fn expect_all(mut popped: Vec<Vec<u8>>, members: &[Vec<u8>]) {
    popped.sort();
    let expected: Vec<_> = members.iter().map(|member| bulk(member)).collect();
    assert!(expected == popped, "members are lost or doubled");
}

#[test]
fn many_members() {
    let members = members(0..MEMBERS);
    let key = b"large-members";
    while_another_is_answered(|connection| {
        add_all(connection, key, &members);
        run(connection, "SCARD large-members", b":100000\r\n");
        expect_set(connection, key, &members);
        for batch in members.chunks(BATCH) {
            let mut requests = Vec::new();
            for member in batch {
                requests.extend(request(&[b"SISMEMBER", key, member]));
                requests.extend(request(&[b"SISMEMBER", key, &member[1..]]));
            }
            exchange(connection, &requests, &b":1\r\n:0\r\n".repeat(BATCH));
        }
        let mut words: Vec<&[u8]> = vec![b"SREM", key];
        words.extend(members[..BATCH].iter().map(|member| &member[..]));
        exchange(connection, &request(&words), b":10000\r\n");
        expect_set(connection, key, &members[BATCH..]);
    });
}

#[test]
fn emptied_with_a_count() {
    let members = members(0..MEMBERS);
    let key = b"large-count";
    while_another_is_answered(|connection| {
        add_all(connection, key, &members);
        run(connection, "SPOP large-count 30000", b"*30000\r\n");
        let mut popped = receive(connection, 30_000);
        run(connection, "SCARD large-count", b":70000\r\n");
        run(connection, "SPOP large-count 60000", b"*60000\r\n");
        popped.extend(receive(connection, 60_000));
        run(connection, "SPOP large-count 100000", b"*10000\r\n");
        popped.extend(receive(connection, 10_000));
        run(connection, "EXISTS large-count", b":0\r\n");
        expect_all(popped, &members);
    });
}

#[test]
fn popped_one_at_a_time() {
    let members = members(0..2 * MEMBERS);
    let (first, later) = members.split_at(MEMBERS);
    let key = b"large-pops";
    on_connection(|connection| {
        add_all(connection, key, first);
        let start = cpu_time();
        let check_time = || {
            let time = cpu_time() - start;
            println!("the server worked for {time:?}");
            assert!(time < POPS_LIMIT, "the server worked for {time:?}");
        };
        let pop = request(&[b"SPOP", key]);
        let mut popped = Vec::new();
        for batch in later.chunks(BATCH) {
            let requests: Vec<_> = batch
                .iter()
                .map(|member| [&pop[..], &request(&[b"SADD", key, member])].concat())
                .collect();
            connection.send(&requests.concat());
            for _ in batch {
                popped.extend(receive(connection, 1));
                connection.expect_reply(b":1\r\n");
            }
            check_time();
        }
        run(connection, "SCARD large-pops", b":100000\r\n");
        while popped.len() < members.len() {
            connection.send(&pop.repeat(BATCH));
            popped.extend(receive(connection, BATCH));
            check_time();
        }
        run(connection, "EXISTS large-pops", b":0\r\n");
        expect_all(popped, &members);
    });
}

#[test]
fn a_member_of_10_megabytes() {
    let member: Vec<u8> = (0..=250).cycle().take(10 * MB).collect();
    let almost = &member[..member.len() - 1];
    let key = b"large-member";
    while_another_is_answered(|connection| {
        run(connection, "SADD large-member a b", b":2\r\n");
        let add = request(&[b"SADD", key, &member]);
        exchange(connection, &add, b":1\r\n");
        exchange(connection, &add, b":0\r\n");
        for (member, reply) in [(&member[..], b":1\r\n"), (almost, b":0\r\n")] {
            exchange(connection, &request(&[b"SISMEMBER", key, member]), reply);
        }
        expect_set(connection, key, &[&member[..], b"a", b"b"]);
        exchange(connection, &request(&[b"SREM", key, &member]), b":1\r\n");
        expect_set(connection, key, &["a", "b"]);
        exchange(connection, &add, b":1\r\n");
        run(connection, "SREM large-member a", b":1\r\n");
        connection.send(&request(&[b"SPOP", key, b"5"]));
        expect_members(connection, b"*2\r\n", &[&member[..], b"b"]);
        run(connection, "EXISTS large-member", b":0\r\n");
    });
}
