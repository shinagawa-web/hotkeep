use support::{Connection, OK, OwnServer, bulk, request, run, start_server};

const ONE: &[u8] = b":1\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const RESET: &str = "config|resetstat";
const COUNT: &[u8] = b"for i = 1, tonumber(ARGV[1]) do end return 1";

fn read_line(connection: &mut Connection) -> String {
    let mut line = String::new();
    while !line.ends_with("\r\n") {
        line.push(connection.receive_exactly(1)[0].into());
    }
    line.trim_end().into()
}

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn information(connection: &mut Connection, line: &str) -> String {
    send(connection, line);
    let start = read_line(connection);
    let length = start.strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn fail(connection: &mut Connection, line: &str) {
    send(connection, line);
    let reply = read_line(connection);
    assert!(reply.starts_with('-'), "{line}: {reply}");
}

fn read_percentiles(line: &str) -> (String, [f64; 3]) {
    let (name, fields) = line.split_once(':').expect(line);
    let name = name.strip_prefix("latency_percentiles_usec_").expect(line);
    let fields: Vec<_> = fields.split(',').collect();
    assert_eq!(fields.len(), 3, "{line}");
    let values = [("p50=", 0), ("p99=", 1), ("p99.9=", 2)].map(|(start, place)| {
        let value: &str = fields[place].strip_prefix(start).expect(line);
        let (_, decimals) = value.split_once('.').expect(line);
        assert_eq!(decimals.len(), 3, "{line}");
        value.parse::<f64>().expect(line)
    });
    assert!(values[0] > 0.0 && values.is_sorted(), "{line}");
    (name.into(), values)
}

fn percentiles(connection: &mut Connection) -> Vec<(String, [f64; 3])> {
    let text = information(connection, "INFO latencystats");
    let lines = text.strip_prefix("# Latencystats\r\n").expect(&text);
    lines.lines().map(read_percentiles).collect()
}

fn check_names(connection: &mut Connection, expected: &[&str]) {
    let found = percentiles(connection).into_iter();
    let mut found: Vec<_> = found.map(|(name, _)| name).collect();
    found.sort();
    let mut expected = expected.to_vec();
    expected.sort();
    assert_eq!(found, expected);
}

fn histogram(connection: &mut Connection, names: &str) -> Vec<(String, u64)> {
    send(connection, &format!("LATENCY HISTOGRAM{names}"));
    let count = read_line(connection)[1..].parse::<usize>().unwrap() / 2;
    let mut found: Vec<_> = (0..count).map(|_| read_histogram(connection)).collect();
    found.sort();
    found
}

fn read_histogram(connection: &mut Connection) -> (String, u64) {
    let [_, name, _, _, field, calls] = [(); 6].map(|()| read_line(connection));
    assert_eq!(field, "calls");
    let [_, field, size] = [(); 3].map(|()| read_line(connection));
    assert_eq!(field, "histogram_usec");
    let pairs = size[1..].parse::<usize>().unwrap() / 2;
    let mut last = [0; 2];
    for _ in 0..pairs {
        let next = [(); 2].map(|()| read_line(connection)[1..].parse::<u64>().unwrap());
        assert!(last[0] < next[0] && last[1] < next[1], "{last:?} {next:?}");
        last = next;
    }
    let calls = calls[1..].parse().unwrap();
    assert_eq!(last[1], calls, "{name}");
    (name, calls)
}

fn expect_histogram(connection: &mut Connection, names: &str, expected: &[(&str, u64)]) {
    let expected = expected
        .iter()
        .map(|(name, calls)| (name.to_string(), *calls));
    let expected: Vec<_> = expected.collect();
    assert_eq!(histogram(connection, names), expected, "{names}");
}

fn start_and_reset() -> (OwnServer, Connection) {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "SET key v", OK);
    run(&mut connection, "CONFIG RESETSTAT", OK);
    (server, connection)
}

fn count_to(connection: &mut Connection, limit: &str) {
    connection.send(&request(&[b"EVAL", COUNT, b"0", limit.as_bytes()]));
    connection.expect_reply(ONE);
}

fn percentiles_with_slow_calls(quick: usize, slow: usize) -> [f64; 3] {
    let (_server, mut connection) = start_and_reset();
    (0..quick).for_each(|_| count_to(&mut connection, "1"));
    (0..slow).for_each(|_| count_to(&mut connection, "20000000"));
    let found = percentiles(&mut connection);
    let line = found.iter().find(|(name, _)| name == "eval");
    line.expect("no line of eval").1
}

#[test]
fn the_section_is_shown_when_it_is_asked_for() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "SET key v", OK);
    for (line, is_shown) in [
        ("INFO", false),
        ("INFO default", false),
        ("INFO all", true),
        ("INFO everything", true),
        ("INFO LatencyStats", true),
        ("INFO default latencystats", true),
        ("INFO commandstats", false),
    ] {
        let text = information(connection, line);
        assert_eq!(text.contains("# Latencystats\r\n"), is_shown, "{line}");
    }
}

#[test]
fn the_section_stands_after_the_errors() {
    let server = start_server();
    let connection = &mut server.connect("");
    for line in [
        "INFO all",
        "INFO everything",
        "INFO keyspace cluster latencystats errorstats",
    ] {
        let text = information(connection, line);
        let titles = text.lines().filter_map(|line| line.strip_prefix("# "));
        let titles: Vec<_> = titles.collect();
        let place = titles.iter().position(|title| *title == "Latencystats");
        let place = place.expect(&text);
        assert_eq!(
            titles[place - 1..place + 2],
            ["Errorstats", "Latencystats", "Cluster"]
        );
    }
}

#[test]
fn each_called_command_has_a_line() {
    let (_server, mut connection) = start_and_reset();
    let connection = &mut connection;
    check_names(connection, &[RESET]);
    run(connection, "get key", &bulk(b"v"));
    run(connection, "GeT key", &bulk(b"v"));
    run(connection, "STRLEN key", ONE);
    run(connection, "OBJECT ENCODING key", &bulk(b"embstr"));
    run(connection, "BLPOP list 0.01", b"*-1\r\n");
    let names = [RESET, "info", "get", "strlen", "object|encoding", "blpop"];
    check_names(connection, &names);
}

#[test]
fn failed_calls_count_and_rejected_calls_do_not() {
    let (_server, mut connection) = start_and_reset();
    let connection = &mut connection;
    run(connection, "LPUSH key v", WRONG_TYPE);
    run(connection, "LLEN key", WRONG_TYPE);
    for line in [
        "GET",
        "STRLEN",
        "NOPE",
        "CONFIG",
        "CONFIG NOPE",
        "CONFIG GET",
    ] {
        fail(connection, line);
    }
    check_names(connection, &[RESET, "lpush", "llen"]);
}

#[test]
fn rejected_calls_between_others_are_left_out() {
    let (_server, mut connection) = start_and_reset();
    let connection = &mut connection;
    let lines = [
        request(&[b"GET", b"key"]),
        request(&[b"GET"]),
        request(&[b"STRLEN", b"key"]),
        request(&[b"STRLEN"]),
        request(&[b"LPUSH", b"key", b"v"]),
    ];
    connection.send(&lines.concat().repeat(10));
    for _ in 0..10 {
        connection.expect_reply(&bulk(b"v"));
        assert!(read_line(connection).starts_with("-ERR "));
        connection.expect_reply(ONE);
        assert!(read_line(connection).starts_with("-ERR "));
        connection.expect_reply(WRONG_TYPE);
    }
    let expected = [("get", 10), ("lpush", 10), ("strlen", 10)];
    expect_histogram(connection, " get lpush strlen", &expected);
}

#[test]
fn queued_commands_count_when_they_run() {
    let (_server, mut connection) = start_and_reset();
    let connection = &mut connection;
    run(connection, "MULTI", OK);
    run(connection, "STRLEN key", QUEUED);
    run(connection, "GET key", QUEUED);
    run(connection, "DISCARD", OK);
    check_names(connection, &[RESET, "multi", "discard"]);
    run(connection, "MULTI", OK);
    run(connection, "EXISTS key", QUEUED);
    run(connection, "LLEN list", QUEUED);
    run(connection, "EXEC", b"*2\r\n:1\r\n:0\r\n");
    let names = [RESET, "multi", "discard", "info", "exists", "llen", "exec"];
    check_names(connection, &names);
}

#[test]
fn reset_forgets_the_times() {
    let (server, mut connection) = start_and_reset();
    let connection = &mut connection;
    let other = &mut server.connect("");
    for _ in 0..2 {
        for client in [&mut *connection, &mut *other] {
            client.send(&request(&[b"GET", b"key"]).repeat(100));
            client.expect_reply(&bulk(b"v").repeat(100));
        }
        run(other, "STRLEN key", ONE);
        check_names(connection, &[RESET, "get", "strlen"]);
        expect_histogram(connection, " get", &[("get", 200)]);
        run(connection, "CONFIG RESETSTAT", OK);
        check_names(connection, &[RESET]);
        run(connection, "CONFIG RESETSTAT", OK);
        expect_histogram(connection, "", &[(RESET, 1)]);
        run(connection, "CONFIG RESETSTAT", OK);
    }
}

#[test]
fn histograms_are_kept_for_each_subcommand() {
    let (_server, mut connection) = start_and_reset();
    let connection = &mut connection;
    for _ in 0..3 {
        run(connection, "CONFIG GET nope", b"*0\r\n");
    }
    run(connection, "OBJECT ENCODING key", &bulk(b"embstr"));
    let both = [("config|get", 3), (RESET, 1)];
    expect_histogram(connection, " config", &both);
    expect_histogram(connection, " Config|Get", &both[..1]);
    expect_histogram(connection, " config|nope encoding", &[]);
    let all = [
        &both[..],
        &[("latency|histogram", 3), ("object|encoding", 1)],
    ]
    .concat();
    expect_histogram(connection, "", &all);
}

#[test]
fn few_slow_calls_change_only_the_high_percentiles() {
    let [half, most, nearly_all] = percentiles_with_slow_calls(58, 2);
    assert!(half * 4.0 < most, "{half} {most}");
    assert!(most <= nearly_all, "{most} {nearly_all}");
    let [_, most, nearly_all] = percentiles_with_slow_calls(59, 1);
    assert!(most * 4.0 < nearly_all, "{most} {nearly_all}");
}
