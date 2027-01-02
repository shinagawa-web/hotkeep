use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};
use support::{Connection, OK, request, run, start_server_with};

const PONG: &[u8] = b"+PONG\r\n";
const SLEEPS: [&str; 5] = ["0.03", "0.3", "0.12", "0.2", "0.03"];
const NOTHING: &[u8] = b"-ERR No samples available for event 'command'\r\n";
const WIDTH: usize = 80;
const PAUSE: Duration = Duration::from_millis(10);
const LONGEST_WAIT: Duration = Duration::from_secs(15);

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

fn read_history(connection: &mut Connection) -> Vec<(u64, u64)> {
    let text = answer(connection, "LATENCY HISTORY command");
    let numbers = text.split("\r\n").filter_map(|line| line.strip_prefix(':'));
    let numbers: Vec<u64> = numbers.map(|number| number.parse().unwrap()).collect();
    numbers.chunks(2).map(|pair| (pair[0], pair[1])).collect()
}

fn draw(history: &[(u64, u64)], now: u64) -> String {
    let times = history.iter().map(|(_, millis)| *millis);
    let (high, low) = (times.clone().max().unwrap(), times.min().unwrap());
    let title = format!("command - high {high} ms, low {low} ms (all time high {high} ms)");
    let mut graph = format!("{title}\n{}\n", "-".repeat(WIDTH));
    let levels = history.iter().map(|(_, millis)| {
        let level = (millis - low) * 12 / (high - low).max(1);
        level.min(11)
    });
    for row in (0..4).rev() {
        graph.extend(levels.clone().map(|level| match level / 3 {
            place if place < row => ' ',
            place if place > row => '|',
            _ => ['_', 'o', '#'][(level % 3) as usize],
        }));
        graph.push('\n');
    }
    let ages: Vec<_> = history
        .iter()
        .map(|(time, _)| format!("{}s", now - time))
        .collect();
    let most = ages.iter().map(String::len).max().unwrap();
    graph.extend(ages.iter().map(|_| ' ').chain(['\n']));
    for row in 0..most {
        graph.extend(ages.iter().map(|age| age.chars().nth(row).unwrap_or(' ')));
        graph.push('\n');
    }
    graph
}

fn seconds() -> u64 {
    let time = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    time.unwrap().as_secs()
}

/// On a busy machine any command can take longer than the threshold and then gets a
/// place in the history. So a graph counts only if the history is the same before and
/// after it. Each second has one place, so the last one has to be over.
fn show_graph(
    connection: &mut Connection,
    is_usable: impl Fn(&[(u64, u64)]) -> bool,
) -> (Vec<(u64, u64)>, String, [u64; 2]) {
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        let history = read_history(connection);
        let before = seconds();
        if is_usable(&history) && history.last().is_none_or(|(last, _)| *last < before) {
            let shown = answer(connection, "LATENCY GRAPH command");
            let after = seconds();
            if read_history(connection) == history {
                return (history, shown, [before, after]);
            }
        }
        assert!(Instant::now() < deadline, "the history is {history:?}");
        if !is_usable(&history) {
            answer(connection, "LATENCY RESET command");
        }
        sleep(PAUSE);
    }
}

fn expect_graph(connection: &mut Connection) {
    let (history, shown, [before, after]) = show_graph(connection, |history| !history.is_empty());
    let mut wanted = (before - 1..=after).map(|now| draw(&history, now));
    let is_right = |graph: String| shown == format!("${}\r\n{graph}\r\n", graph.len());
    assert!(wanted.any(is_right), "{shown}, the history is {history:?}");
}

fn expect_nothing(connection: &mut Connection) {
    let (_, shown, _) = show_graph(connection, <[_]>::is_empty);
    assert_eq!(shown.as_bytes(), NOTHING);
}

#[test]
fn the_graph_shows_the_history() {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let connection = &mut server.connect("graph");
    run(connection, "CONFIG SET latency-monitor-threshold 25", OK);
    expect_nothing(connection);
    for time in SLEEPS {
        run(connection, &format!("DEBUG SLEEP {time}"), OK);
        expect_graph(connection);
    }
    let help = answer(connection, "LATENCY HELP");
    assert!(help.contains("GRAPH <event>"), "{help}");
    answer(connection, "HELLO 3");
    let shown = answer(connection, "LATENCY graph command");
    assert!(shown.contains("\r\ntxt:command - high "), "{shown}");
}

#[test]
fn other_events_and_wrong_numbers_of_words() {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let connection = &mut server.connect("errors");
    run(connection, "CONFIG SET latency-monitor-threshold 25", OK);
    run(connection, "DEBUG SLEEP 0.03", OK);
    let other = b"-ERR No samples available for event 'other'\r\n";
    run(connection, "LATENCY GRAPH other", other);
    let error = b"-ERR wrong number of arguments for 'latency|graph' command\r\n";
    run(connection, "LATENCY GRAPH", error);
    run(connection, "LATENCY GRAPH command other", error);
    run(connection, "LATENCY RESET command", b":1\r\n");
    expect_nothing(connection);
}
