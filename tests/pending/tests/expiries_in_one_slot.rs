use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use support::{Connection, OK, exchange, request, run, start_cluster};

const LIMIT: Duration = Duration::from_secs(30);
const PAUSE: Duration = Duration::from_millis(10);
const KEYS: u64 = 700;
const HOUR: u64 = 3_600_000;

// Numbers that look random and are the same in each run.
struct Numbers(u64);

impl Numbers {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005);
        self.0 = self.0.wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % limit
    }
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    since.as_millis() as u64
}

fn key(number: u64) -> String {
    format!("{{slot}}:{number}")
}

fn line(text: &str) -> Vec<u8> {
    let words: Vec<_> = text.split(' ').map(str::as_bytes).collect();
    request(&words)
}

fn send_all(connection: &mut Connection, steps: &[(String, String)]) {
    for steps in steps.chunks(100) {
        let requests: Vec<_> = steps.iter().map(|(text, _)| line(text)).collect();
        let replies: Vec<_> = steps.iter().map(|(_, reply)| reply.as_bytes()).collect();
        exchange(connection, &requests.concat(), &replies.concat());
    }
}

fn wait_for_size(connection: &mut Connection, size: usize) {
    let deadline = Instant::now() + LIMIT;
    let wanted = format!(":{size}\r\n");
    loop {
        connection.send(&line("DBSIZE"));
        let mut reply = Vec::new();
        while !reply.ends_with(b"\r\n") {
            reply.extend(connection.receive_exactly(1));
        }
        if reply == wanted.as_bytes() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{} keys, not {size}",
            reply.escape_ascii()
        );
        sleep(PAUSE);
    }
}

fn expect_times(connection: &mut Connection, times: &BTreeMap<u64, Option<u64>>) {
    let steps = (0..KEYS).map(|number| {
        let time = match times.get(&number) {
            None => ":-2\r\n".into(),
            Some(None) => ":-1\r\n".into(),
            Some(Some(time)) => format!(":{time}\r\n"),
        };
        (format!("PEXPIRETIME {}", key(number)), time)
    });
    send_all(connection, &steps.collect::<Vec<_>>());
}

#[test]
fn many_changes_of_many_expiries() {
    let server = start_cluster(1).remove(0);
    let mut connection = server.connect("");
    let (mut numbers, mut times) = (Numbers(1), BTreeMap::new());
    let start = now() + HOUR;
    let mut steps = Vec::new();
    for _ in 0..12_000 {
        let number = numbers.below(KEYS);
        let (name, time) = (key(number), start + numbers.below(HOUR));
        match numbers.below(8) {
            0 => {
                let was_there = times.remove(&number).is_some();
                steps.push((
                    format!("DEL {name}"),
                    format!(":{}\r\n", u8::from(was_there)),
                ));
            }
            1 => {
                let ended = times.get_mut(&number).and_then(Option::take).is_some();
                steps.push((
                    format!("PERSIST {name}"),
                    format!(":{}\r\n", u8::from(ended)),
                ));
            }
            2..5 => {
                let found = times.get_mut(&number).map(|held| *held = Some(time));
                let reply = format!(":{}\r\n", u8::from(found.is_some()));
                steps.push((format!("PEXPIREAT {name} {time}"), reply));
            }
            _ => {
                times.insert(number, Some(time));
                steps.push((format!("SET {name} value PXAT {time}"), "+OK\r\n".into()));
            }
        }
    }
    send_all(&mut connection, &steps);
    expect_times(&mut connection, &times);
    let soon = now() + 300;
    let mut steps = Vec::new();
    for (number, time) in &mut times {
        if numbers.below(3) == 0 {
            *time = None;
            steps.push((format!("PERSIST {}", key(*number)), String::new()));
        } else if numbers.below(2) == 0 {
            let time = soon + numbers.below(300);
            steps.push((
                format!("PEXPIREAT {} {time}", key(*number)),
                ":1\r\n".into(),
            ));
        }
    }
    let ending = steps.iter().filter(|(_, reply)| !reply.is_empty());
    let ending: Vec<_> = ending.cloned().collect();
    assert!(ending.len() > 100, "only {} keys end", ending.len());
    for (text, _) in steps.iter().filter(|(_, reply)| reply.is_empty()) {
        connection.send(&line(text));
        assert_eq!(connection.receive_exactly(4).len(), 4);
    }
    send_all(&mut connection, &ending);
    for (text, _) in &ending {
        let number = text.split([':', ' ']).nth(2).unwrap();
        times.remove(&number.parse().unwrap());
    }
    wait_for_size(&mut connection, times.len());
    expect_times(&mut connection, &times);
}

#[test]
fn keys_that_end_in_the_order_they_came() {
    let server = start_cluster(1).remove(0);
    let mut connection = server.connect("");
    let start = now() + 1000;
    let steps: Vec<_> = (0..KEYS)
        .map(|number| {
            let time = start + number;
            let text = format!("SET {} value PXAT {time}", key(number));
            (text, "+OK\r\n".to_string())
        })
        .collect();
    send_all(&mut connection, &steps);
    run(&mut connection, "SET {slot}:stays value", OK);
    wait_for_size(&mut connection, 1);
}

#[test]
fn only_ending_keys_leave_a_full_slot() {
    let server = start_cluster(1).remove(0);
    let mut connection = server.connect("");
    let value = "v".repeat(500);
    let lasting = (0..20 * KEYS).map(|number| format!("SET {{slot}}:lasting:{number} {value}"));
    let ending = (0..KEYS).map(|number| format!("SET {} {value} EX 3600", key(number)));
    let steps: Vec<_> = lasting
        .chain(ending)
        .map(|text| (text, "+OK\r\n".to_string()))
        .collect();
    run(
        &mut connection,
        "CONFIG SET maxmemory-policy volatile-lru",
        OK,
    );
    run(&mut connection, "CONFIG SET maxmemory 1gb", OK);
    send_all(&mut connection, &steps);
    run(&mut connection, "CONFIG SET maxmemory 1mb", OK);
    wait_for_size(&mut connection, 20 * KEYS as usize);
    let steps: Vec<_> = (0..20 * KEYS)
        .map(|number| (format!("EXISTS {{slot}}:lasting:{number}"), ":1\r\n".into()))
        .collect();
    send_all(&mut connection, &steps);
}
