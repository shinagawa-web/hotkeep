use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};
use support::{Connection, OK, OwnServer, request, run, start_server_with};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const PONG: &[u8] = b"+PONG\r\n";
const SETS: u64 = 3;
const MEMBERS: usize = 300_000;
const TOGETHER: usize = 1000;

fn answer(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&[request(&words), request(&[b"PING"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(PONG) {
        reply.extend(connection.receive_exactly(1));
    }
    reply.truncate(reply.len() - PONG.len());
    String::from_utf8(reply).unwrap()
}

fn numbers(connection: &mut Connection, line: &str) -> Vec<u64> {
    let text = answer(connection, line);
    let numbers = text.split("\r\n").filter_map(|line| line.strip_prefix(':'));
    numbers.map(|number| number.parse().unwrap()).collect()
}

fn places(connection: &mut Connection, event: &str) -> Vec<(u64, u64)> {
    let numbers = numbers(connection, &format!("LATENCY HISTORY {event}"));
    numbers.chunks(2).map(|pair| (pair[0], pair[1])).collect()
}

fn time() -> Duration {
    SystemTime::UNIX_EPOCH.elapsed().unwrap()
}

fn wait_for_a_new_second() -> u64 {
    let wait = 1_000_000_000 - time().subsec_nanos();
    sleep(Duration::from_nanos(wait.into()) + PAUSE);
    time().as_secs()
}

fn start(threshold: &str) -> OwnServer {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let line = format!("CONFIG SET latency-monitor-threshold {threshold}");
    run(&mut server.connect("setup"), &line, OK);
    server
}

/// Gives the second in which all the commands ended.
fn sleep_in_one_second(connection: &mut Connection, times: &[&str]) -> Option<u64> {
    let second = wait_for_a_new_second();
    for time in times {
        run(connection, &format!("DEBUG SLEEP {time}"), OK);
    }
    (time().as_secs() == second).then_some(second)
}

#[test]
fn slow_commands_of_one_second_have_one_place() {
    let server = start("25");
    let connection = &mut server.connect("places");
    let deadline = Instant::now() + LIMIT;
    let [first, second] = loop {
        answer(connection, "LATENCY RESET");
        let first = sleep_in_one_second(connection, &["0.03", "0.06", "0.04"]);
        let second = sleep_in_one_second(connection, &["0.05", "0.03"]);
        if let (Some(first), Some(second)) = (first, second) {
            break [first, second];
        }
        assert!(Instant::now() < deadline, "the machine is too busy");
    };
    let latest = numbers(connection, "LATENCY LATEST");
    let found = places(connection, "command");
    let [(time, high), (next, last), ..] = found[..] else {
        panic!("{found:?}");
    };
    assert_eq!([time, next], [first, second], "{found:?}");
    assert!(
        found.is_sorted_by(|one, other| one.0 < other.0),
        "{found:?}"
    );
    assert!(high >= 60 && last >= 50, "{found:?}");
    let [_, _, most, sum, count] = latest[..] else {
        panic!("{latest:?}");
    };
    assert!(most >= high && sum >= 210 && count >= 5, "{latest:?}");
    assert!(latest[0] >= next && latest[1] >= 25, "{latest:?}");
    let graph = answer(connection, "LATENCY GRAPH command");
    let count = places(connection, "command").len();
    let column = graph.trim_end_matches("\r\n").lines().nth(3);
    assert!(column.is_some_and(|line| line.len() <= count), "{graph}");
}

#[test]
fn the_latest_time_is_the_highest_of_its_second() {
    let server = start("25");
    let connection = &mut server.connect("latest");
    let deadline = Instant::now() + LIMIT;
    loop {
        answer(connection, "LATENCY RESET");
        let second = sleep_in_one_second(connection, &["0.09", "0.03"]);
        let latest = numbers(connection, "LATENCY LATEST");
        if second == Some(latest[0]) {
            assert!(latest[1] >= 90 && latest[1] == latest[2], "{latest:?}");
            assert!(latest[3] >= latest[1] + 30 && latest[4] >= 2, "{latest:?}");
            return;
        }
        assert!(Instant::now() < deadline, "the machine is too busy");
    }
}

#[test]
fn other_events_of_one_second_have_one_place() {
    let server = start("1");
    let connection = &mut server.connect("events");
    run(connection, "CONFIG SET lazyfree-lazy-expire no", OK);
    for set in 0..SETS {
        for start in (0..MEMBERS).step_by(TOGETHER) {
            let members = (start..start + TOGETHER).map(|number| format!("member:{number}"));
            let line = format!("SADD {set} {}", members.collect::<Vec<_>>().join(" "));
            run(connection, &line, format!(":{TOGETHER}\r\n").as_bytes());
        }
    }
    let second = wait_for_a_new_second() + 1;
    for set in 0..SETS {
        let line = format!("PEXPIREAT {set} {}", second * 1000 + 50 + set * 200);
        run(connection, &line, b":1\r\n");
    }
    let deadline = Instant::now() + LIMIT;
    while answer(connection, "DBSIZE") != ":0\r\n" {
        assert!(Instant::now() < deadline, "the sets are still there");
        sleep(PAUSE);
    }
    sleep(PAUSE);
    run(connection, "CONFIG SET latency-monitor-threshold 0", OK);
    let found = places(connection, "expire-cycle");
    assert!(!found.is_empty());
    assert!(
        found.is_sorted_by(|one, other| one.0 < other.0),
        "{found:?}"
    );
    let latest = answer(connection, "LATENCY LATEST");
    let latest = latest.split("expire-cycle\r\n").nth(1).unwrap();
    let latest: Vec<_> = latest.split("\r\n").take(5).collect();
    let (time, millis) = found.last().unwrap();
    assert_eq!(latest[..2], [format!(":{time}"), format!(":{millis}")]);
    let count: usize = latest[4][1..].parse().unwrap();
    assert!(count > found.len(), "{latest:?}, {found:?}");
}
