use std::ops::Range;
use support::{Connection, array, bulk, exchange, key, on_connection, request, run};

const SIZES: [usize; 4] = [10, 600, 1000, 5000];
const PRIME: usize = 7919;

fn fill(connection: &mut Connection, name: &str, numbers: &[usize], score: fn(usize) -> usize) {
    let words: Vec<_> = numbers
        .iter()
        .flat_map(|number| [score(*number).to_string().into_bytes(), member(*number)])
        .collect();
    let mut request_words = vec![&b"ZADD"[..], name.as_bytes()];
    request_words.extend(words.iter().map(Vec::as_slice));
    let reply = format!(":{}\r\n", numbers.len());
    exchange(connection, &request(&request_words), reply.as_bytes());
}

fn mixed(size: usize) -> Vec<usize> {
    (0..size).map(|number| number * PRIME % size).collect()
}

fn member(number: usize) -> Vec<u8> {
    key("member", 10_000 + number)
}

fn ranges(size: usize) -> [Range<usize>; 7] {
    [
        0..size / 2,
        size / 4..size / 4 * 3,
        size / 2..size,
        size / 10..size / 5,
        size / 100..size - size / 100,
        size / 2..size / 2 + 1,
        0..size,
    ]
}

fn expect_left(
    connection: &mut Connection,
    name: &str,
    size: usize,
    removed: &Range<usize>,
    score: fn(usize) -> usize,
) {
    let left: Vec<_> = (0..size)
        .filter(|number| !removed.contains(number))
        .collect();
    let members: Vec<_> = left.iter().map(|number| member(*number)).collect();
    run(connection, &format!("ZRANGE {name} 0 -1"), &array(&members));
    let (mut requests, mut replies) = (Vec::new(), Vec::new());
    for number in 0..size {
        let member = member(number);
        requests.extend(request(&[b"ZSCORE", name.as_bytes(), &member]));
        requests.extend(request(&[b"ZRANK", name.as_bytes(), &member]));
        match left.binary_search(&number) {
            Ok(rank) => {
                replies.extend(bulk(score(number).to_string().as_bytes()));
                replies.extend(format!(":{rank}\r\n").into_bytes());
            }
            Err(_) => replies.extend(b"$-1\r\n$-1\r\n"),
        }
    }
    exchange(connection, &requests, &replies);
}

fn check(name: &str, score: fn(usize) -> usize, remove: fn(&str, &Range<usize>) -> String) {
    on_connection(|connection| {
        for size in SIZES {
            for (position, range) in ranges(size).iter().enumerate() {
                let name = format!("{name}-{size}-{position}");
                fill(connection, &name, &mixed(size), score);
                let reply = format!(":{}\r\n", range.len());
                run(connection, &remove(&name, range), reply.as_bytes());
                expect_left(connection, &name, size, range, score);
                let again: Vec<_> = range.clone().rev().collect();
                fill(connection, &name, &again, score);
                expect_left(connection, &name, size, &(0..0), score);
            }
        }
    });
}

#[test]
fn wide_removals_by_rank() {
    check(
        "wide-rank",
        |number| number,
        |name, range| format!("ZREMRANGEBYRANK {name} {} {}", range.start, range.end - 1),
    );
}

#[test]
fn wide_removals_by_score() {
    check(
        "wide-score",
        |number| number,
        |name, range| format!("ZREMRANGEBYSCORE {name} {} ({}", range.start, range.end),
    );
}

#[test]
fn wide_removals_by_name() {
    check(
        "wide-name",
        |_| 0,
        |name, range| {
            let (least, most) = (10_000 + range.start, 10_000 + range.end);
            format!("ZREMRANGEBYLEX {name} [member:{least} (member:{most}")
        },
    );
}
