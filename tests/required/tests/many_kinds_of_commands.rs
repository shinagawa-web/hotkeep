use support::{Connection, OK, bulk, exchange, request, run, start_server};

const ONE: &[u8] = b":1\r\n";
const KINDS: usize = 40;
const ROUNDS: usize = 3;

fn read_line(connection: &mut Connection) -> String {
    let mut line = String::new();
    while !line.ends_with("\r\n") {
        line.push(connection.receive_exactly(1)[0].into());
    }
    line.trim_end().into()
}

fn information(connection: &mut Connection, section: &str) -> String {
    connection.send(&request(&[b"INFO", section.as_bytes()]));
    let start = read_line(connection);
    let length = start.strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn expect_calls(connection: &mut Connection, name: &str, calls: usize) {
    let text = information(connection, "commandstats");
    let start = format!("cmdstat_{name}:calls={calls},");
    assert!(text.contains(&start), "{start} {text}");
    let end = ",rejected_calls=0,failed_calls=0";
    let mut lines = text.lines().filter(|line| line.starts_with(&start));
    assert!(lines.all(|line| line.ends_with(end)), "{text}");
}

fn expect_times(connection: &mut Connection, name: &str, calls: usize) {
    connection.send(&request(&[b"LATENCY", b"HISTOGRAM", name.as_bytes()]));
    let lines = [(); 7].map(|()| read_line(connection));
    assert_eq!(lines[2], name);
    assert_eq!(lines[6], format!(":{calls}"));
    let size = [(); 3].map(|()| read_line(connection))[2][1..].parse::<usize>();
    (0..size.unwrap()).for_each(|_| drop(read_line(connection)));
}

fn spell(name: &str, number: usize) -> String {
    let letters = name.chars().enumerate();
    let letters = letters.map(|(place, letter)| match number >> place & 1 {
        0 => letter.to_ascii_uppercase(),
        _ => letter.to_ascii_lowercase(),
    });
    letters.collect()
}

fn spelled(name: &str) -> Vec<u8> {
    let requests = (0..KINDS).map(|number| request(&[spell(name, number).as_bytes(), b"key"]));
    requests.collect::<Vec<_>>().concat()
}

#[test]
fn counts_each_kind_sent_one_at_a_time() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "SET key value", OK);
    run(connection, "CONFIG RESETSTAT", OK);
    for number in 0..KINDS * ROUNDS {
        run(
            connection,
            &format!("{} key", spell("strlen", number % KINDS)),
            b":5\r\n",
        );
        run(connection, "GET key", &bulk(b"value"));
    }
    for (name, calls) in [("strlen", KINDS * ROUNDS), ("get", KINDS * ROUNDS)] {
        expect_calls(connection, name, calls);
        expect_times(connection, name, calls);
    }
}

#[test]
fn counts_each_kind_sent_at_once() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "SET key value", OK);
    run(connection, "CONFIG RESETSTAT", OK);
    for _ in 0..ROUNDS {
        exchange(connection, &spelled("exists"), &ONE.repeat(KINDS));
        exchange(connection, &spelled("strlen"), &b":5\r\n".repeat(KINDS));
    }
    for name in ["exists", "strlen"] {
        expect_calls(connection, name, KINDS * ROUNDS);
        expect_times(connection, name, KINDS * ROUNDS);
    }
}

#[test]
fn logs_the_name_of_a_kind_used_after_many_others() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "SET key value", OK);
    exchange(connection, &spelled("exists"), &ONE.repeat(KINDS));
    run(connection, "CONFIG SET slowlog-log-slower-than 0", OK);
    run(connection, "STRLEN key", b":5\r\n");
    run(connection, "CONFIG SET slowlog-log-slower-than -1", OK);
    connection.send(&request(&[b"SLOWLOG", b"GET", b"1"]));
    let lines = [(); 10].map(|()| read_line(connection));
    assert_eq!(lines[5..], ["*2", "$6", "STRLEN", "$3", "key"]);
    (0..4).for_each(|_| drop(read_line(connection)));
}

#[test]
fn a_connection_works_after_it_leaves_its_channels() {
    let server = start_server();
    let [connection, other] = &mut [server.connect(""), server.connect("")];
    for _ in 0..ROUNDS {
        for (name, count) in [("subscribe", 1), ("unsubscribe", 0)] {
            let reply = [b"*3\r\n", &*bulk(name.as_bytes()), &bulk(b"news")].concat();
            let reply = [reply, format!(":{count}\r\n").into_bytes()].concat();
            run(connection, &format!("{name} news"), &reply);
        }
        run(other, "PUBLISH news text", b":0\r\n");
        run(connection, "SET key value", OK);
        run(connection, "GET key", &bulk(b"value"));
    }
    expect_calls(connection, "get", ROUNDS);
}

fn read_reply(connection: &mut Connection) -> Vec<String> {
    connection.send(&request(&[b"PING", b"the end"]));
    let mut lines = Vec::new();
    while lines.last().is_none_or(|line| line != "the end") {
        lines.push(read_line(connection));
    }
    lines
}

#[test]
fn a_command_is_described_the_same_way_again() {
    let server = start_server();
    let [second, third] = &mut [server.connect(""), server.connect("")];
    third.send(&request(&[b"HELLO", b"3"]));
    read_reply(third);
    let ask = request(&[b"COMMAND", b"INFO", b"get", b"object"]);
    let [first_of_second, first_of_third] = [&mut *second, &mut *third].map(|connection| {
        connection.send(&ask);
        read_reply(connection)
    });
    assert_eq!(first_of_second[2..4], ["$3", "get"]);
    assert_ne!(first_of_second, first_of_third);
    for (connection, first) in [(second, first_of_second), (third, first_of_third)] {
        connection.send(&ask);
        let [mut first, mut again] = [first, read_reply(connection)];
        first.sort();
        again.sort();
        assert_eq!(first, again);
    }
}
