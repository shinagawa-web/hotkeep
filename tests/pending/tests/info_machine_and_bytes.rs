use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, bulk, exchange, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const ONE: &[u8] = b":1\r\n";
const PONG: &[u8] = b"+PONG\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";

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

fn find<'a>(text: &'a str, name: &str) -> &'a str {
    let mut lines = text.lines().filter_map(|line| line.split_once(':'));
    let found = lines.find(|(field, _)| *field == name);
    let Some((_, value)) = found else {
        panic!("INFO has no {name}: {text:?}");
    };
    value
}

fn number(text: &str, name: &str) -> usize {
    let value = find(text, name);
    let number = value.parse();
    number.unwrap_or_else(|_| panic!("{name} is {value:?}"))
}

fn bytes(text: &str) -> (usize, usize) {
    let received = number(text, "total_net_input_bytes");
    (received, number(text, "total_net_output_bytes"))
}

fn expect_bytes(
    connection: &mut Connection,
    (received, sent): (usize, usize),
    work: impl FnOnce(&mut Connection),
) {
    let before = information(connection, "stats");
    work(connection);
    let after = bytes(&information(connection, "stats"));
    let (old_received, old_sent) = bytes(&before);
    let asked = request(&[b"INFO", b"stats"]).len();
    assert_eq!(after.0 - old_received, received + asked, "received");
    let shown = bulk(before.as_bytes()).len();
    assert_eq!(after.1 - old_sent, sent + shown, "sent");
}

fn processor_time(connection: &mut Connection) -> [f64; 2] {
    let text = information(connection, "cpu");
    assert!(text.starts_with("# CPU\r\n"), "{text:?}");
    ["used_cpu_sys", "used_cpu_user"].map(|name| {
        let value = find(&text, name);
        let (_, decimals) = value.split_once('.').expect(value);
        assert_eq!(decimals.len(), 6, "{name} is {value}");
        value.parse().unwrap()
    })
}

fn expect_channels(connection: &mut Connection, channels: usize, patterns: usize) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let text = information(connection, "stats");
        let found = ["pubsub_channels", "pubsub_patterns"].map(|name| number(&text, name));
        if found == [channels, patterns] {
            return;
        }
        assert!(Instant::now() < deadline, "{found:?}");
        sleep(PAUSE);
    }
}

fn subscribe(server: &OwnServer, line: &str) -> Connection {
    let mut connection = server.connect("");
    let (kind, name) = line.split_once(' ').unwrap();
    let kind = kind.to_ascii_lowercase();
    let reply = [
        b"*3\r\n",
        &*bulk(kind.as_bytes()),
        &bulk(name.as_bytes()),
        ONE,
    ];
    run(&mut connection, line, &reply.concat());
    connection
}

fn histogram_calls(connection: &mut Connection, name: &str) -> usize {
    connection.send(&request(&[b"LATENCY", b"HISTOGRAM", name.as_bytes()]));
    connection.send(&request(&[b"PING"]));
    let mut lines = Vec::new();
    while lines.last().is_none_or(|line| line != "+PONG") {
        lines.push(read_line(connection));
    }
    let place = lines.iter().position(|line| line == "calls");
    place.map_or(0, |place| lines[place + 1][1..].parse().unwrap())
}

#[test]
fn processor_time_grows() {
    let server = start_server();
    let connection = &mut server.connect("");
    let [system, user] = processor_time(connection);
    let deadline = Instant::now() + LIMIT;
    loop {
        connection.send(&request(&[b"PING"]).repeat(1000));
        connection.expect_reply(&PONG.repeat(1000));
        let now = processor_time(connection);
        assert!(now[0] >= system && now[1] >= user, "{now:?}");
        if now[0] + now[1] > system + user {
            return;
        }
        assert!(Instant::now() < deadline, "the processor time stays");
    }
}

#[test]
fn processor_time_is_shown_by_default_and_not_reset() {
    let server = start_server();
    let connection = &mut server.connect("");
    for section in ["default", "all", "everything", "CPU"] {
        let text = information(connection, section);
        assert!(text.contains("# CPU\r\nused_cpu_sys:"), "{section}");
    }
    let [system, user] = processor_time(connection);
    run(connection, "CONFIG RESETSTAT", OK);
    let after = processor_time(connection);
    assert!(after[0] >= system && after[1] >= user, "{after:?}");
}

#[test]
fn bytes_of_single_commands_and_pipelines() {
    let server = start_server();
    let connection = &mut server.connect("");
    expect_bytes(connection, (0, 0), |_| ());
    let set = request(&[b"SET", b"key", b"value"]);
    let get = request(&[b"GET", b"key"]);
    let received = set.len() + get.len();
    let sent = OK.len() + bulk(b"value").len();
    expect_bytes(connection, (received, sent), |connection| {
        exchange(connection, &set, OK);
        exchange(connection, &get, &bulk(b"value"));
    });
    let sizes = (get.len() * 100, bulk(b"value").len() * 100);
    expect_bytes(connection, sizes, |connection| {
        connection.send(&get.repeat(100));
        connection.expect_reply(&bulk(b"value").repeat(100));
    });
}

#[test]
fn bytes_of_large_and_split_values() {
    let server = start_server();
    let connection = &mut server.connect("");
    let value = vec![b'x'; 3_000_000];
    let set = request(&[b"SET", b"key", &value]);
    expect_bytes(connection, (set.len(), OK.len()), |connection| {
        exchange(connection, &set, OK);
    });
    let get = request(&[b"GET", b"key"]);
    let reply = bulk(&value);
    expect_bytes(connection, (get.len(), reply.len()), |connection| {
        connection.send(&get[..7]);
        sleep(PAUSE);
        exchange(connection, &get[7..], &reply);
    });
}

#[test]
fn bytes_of_other_connections() {
    let server = start_server();
    let connection = &mut server.connect("");
    let ping = request(&[b"PING"]);
    let quit = request(&[b"QUIT"]);
    let sizes = (10 * (ping.len() + quit.len()), 10 * (PONG.len() + OK.len()));
    expect_bytes(connection, sizes, |_| {
        for _ in 0..10 {
            let mut other = server.connect("");
            exchange(&mut other, &ping, PONG);
            exchange(&mut other, &quit, OK);
        }
    });
}

#[test]
fn bytes_of_messages() {
    let server = start_server();
    let connection = &mut server.connect("");
    let mut subscribers = [(); 3].map(|()| subscribe(&server, "SUBSCRIBE news"));
    let publish = request(&[b"PUBLISH", b"news", b"text"]);
    let message = b"*3\r\n$7\r\nmessage\r\n$4\r\nnews\r\n$4\r\ntext\r\n";
    let sizes = (publish.len(), b":3\r\n".len() + 3 * message.len());
    expect_bytes(connection, sizes, |connection| {
        exchange(connection, &publish, b":3\r\n");
        for subscriber in &mut subscribers {
            subscriber.expect_reply(message);
        }
    });
}

#[test]
fn reset_sets_the_bytes_to_zero() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "SET key v", OK);
    run(connection, "CONFIG RESETSTAT", OK);
    let asked = request(&[b"INFO", b"stats"]).len();
    let text = information(connection, "stats");
    assert_eq!(bytes(&text), (asked, OK.len()));
}

#[test]
fn channels_and_patterns_are_counted() {
    let server = start_server();
    let connection = &mut server.connect("");
    expect_channels(connection, 0, 0);
    let first = subscribe(&server, "SUBSCRIBE a");
    let same = subscribe(&server, "SUBSCRIBE a");
    let other = subscribe(&server, "SUBSCRIBE b");
    expect_channels(connection, 2, 0);
    let pattern = subscribe(&server, "PSUBSCRIBE a*");
    let _sharded = subscribe(&server, "SSUBSCRIBE c");
    expect_channels(connection, 2, 1);
    run(connection, "CONFIG RESETSTAT", OK);
    expect_channels(connection, 2, 1);
    drop(first);
    drop(other);
    expect_channels(connection, 1, 1);
    drop(same);
    drop(pattern);
    expect_channels(connection, 0, 0);
}

#[test]
fn the_system_is_shown() {
    let server = start_server();
    let connection = &mut server.connect("");
    let text = information(connection, "server");
    let release = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap();
    let start = format!("Linux {} ", release.trim_end());
    let machine = find(&text, "os").strip_prefix(&start).expect(&text);
    assert!(!machine.is_empty() && !machine.contains(' '), "{machine:?}");
}

#[test]
fn the_run_has_an_id() {
    let servers = [start_server(), start_server()];
    let ask = |server: &OwnServer| {
        let text = information(&mut server.connect(""), "server");
        let id = find(&text, "run_id").to_string();
        let is_digit = |digit| matches!(digit, b'0'..=b'9' | b'a'..=b'f');
        assert!(id.len() == 40 && id.bytes().all(is_digit), "{id:?}");
        id
    };
    let ids = servers.each_ref().map(ask);
    assert_ne!(ids[0], ids[1]);
    run(&mut servers[0].connect(""), "CONFIG RESETSTAT", OK);
    assert_eq!(servers.each_ref().map(ask), ids);
    servers[0].start_again();
    assert_ne!(ask(&servers[0]), ids[0]);
}

#[test]
fn histograms_leave_out_rejected_calls() {
    let server = start_server();
    let connection = &mut server.connect("");
    let refuse = |name: &str| {
        let text = format!("-ERR wrong number of arguments for '{name}' command\r\n");
        text.into_bytes()
    };
    run(connection, "LPUSH list v", ONE);
    for name in ["get", "strlen"] {
        run(connection, name, &refuse(name));
        assert_eq!(histogram_calls(connection, name), 0, "{name}");
        let key = request(&[name.as_bytes(), b"list"]);
        let requests = [&*key, &request(&[name.as_bytes()]), &key];
        connection.send(&requests.concat());
        connection.expect_reply(&[WRONG_TYPE, &refuse(name), WRONG_TYPE].concat());
        assert_eq!(histogram_calls(connection, name), 2, "{name}");
    }
    run(connection, "GET no", MISSING);
    assert_eq!(histogram_calls(connection, "get"), 3);
    run(connection, "MULTI", OK);
    run(connection, "GET", &refuse("get"));
    run(connection, "DISCARD", OK);
    assert_eq!(histogram_calls(connection, "get"), 3);
}
