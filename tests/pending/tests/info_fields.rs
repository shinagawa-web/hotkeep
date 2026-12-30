use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, set, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const MEGABYTE: u64 = 1024 * 1024;
const ONE: &[u8] = b":1\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const SECTIONS: [&str; 8] = [
    "# Server",
    "# Clients",
    "# Memory",
    "# Persistence",
    "# Stats",
    "# Replication",
    "# Cluster",
    "# Keyspace",
];

fn read_text(connection: &mut Connection) -> String {
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn information(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    read_text(connection)
}

fn find<'a>(text: &'a str, name: &str) -> &'a str {
    let mut lines = text.lines().filter_map(|line| line.split_once(':'));
    let found = lines.find(|(field, _)| *field == name);
    let Some((_, value)) = found else {
        panic!("INFO has no {name}: {text:?}");
    };
    value
}

fn number(text: &str, name: &str) -> u64 {
    let value = find(text, name);
    let number = value.parse();
    number.unwrap_or_else(|_| panic!("{name} is {value:?}"))
}

fn is_decimal(value: &str) -> bool {
    let is_number = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let parts = value.split_once('.');
    parts.is_some_and(|(whole, rest)| is_number(whole) && rest.len() == 2 && is_number(rest))
}

fn check_human(text: &str, name: &str) {
    let bytes = number(text, name) as f64;
    let shown = find(text, &format!("{name}_human"));
    let (value, unit) = shown.split_at(shown.len() - 1);
    let size = match unit {
        "B" => 1.0,
        "K" => 1024.0,
        "M" => 1024.0 * 1024.0,
        "G" => 1024.0 * 1024.0 * 1024.0,
        _ => panic!("{name}_human is {shown:?}"),
    };
    assert!(
        unit == "B" || is_decimal(value),
        "{name}_human is {shown:?}"
    );
    let difference = (value.parse::<f64>().unwrap() * size - bytes).abs();
    assert!(
        difference <= size * 0.01,
        "{name} is {bytes}, {name}_human is {shown:?}"
    );
}

fn wait_until(connection: &mut Connection, line: &str, is_right: impl Fn(&str) -> bool) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let text = information(connection, line);
        if is_right(&text) {
            return;
        }
        assert!(Instant::now() < deadline, "{line} stays {text:?}");
        sleep(PAUSE);
    }
}

fn check_keyspace(connection: &mut Connection, databases: &[(&str, u64, u64)]) {
    let text = information(connection, "INFO keyspace");
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("# Keyspace"), "{text:?}");
    for (name, keys, expires) in databases {
        let line = lines.next().expect(&text);
        let start = format!("{name}:keys={keys},expires={expires},avg_ttl=");
        let rest = line.strip_prefix(&start);
        let rest = rest.unwrap_or_else(|| panic!("expected {start}, received {line}"));
        let left: u64 = rest.split(',').next().unwrap().parse().expect(line);
        assert!(left <= 1_000_000, "{line}");
    }
    assert_eq!(lines.next(), None, "{text:?}");
}

fn headers(text: &str) -> Vec<&str> {
    let lines = text.lines().filter(|line| SECTIONS.contains(line));
    lines.collect()
}

#[test]
fn maxmemory_and_its_policy() {
    let server = start_server();
    let connection = &mut server.connect("");
    let text = information(connection, "INFO memory");
    number(&text, "maxmemory");
    for (given, bytes, human) in [
        ("100mb", 104_857_600, "100.00M"),
        ("3gb", 3_221_225_472, "3.00G"),
        ("123456789", 123_456_789, "117.74M"),
        ("0", 0, "0B"),
    ] {
        run(connection, &format!("CONFIG SET maxmemory {given}"), OK);
        let text = information(connection, "INFO memory");
        assert_eq!(number(&text, "maxmemory"), bytes);
        assert_eq!(find(&text, "maxmemory_human"), human);
    }
    for policy in ["noeviction", "allkeys-lru", "noeviction"] {
        let line = format!("CONFIG SET maxmemory-policy {policy}");
        run(connection, &line, OK);
        let text = information(connection, "INFO memory");
        assert_eq!(find(&text, "maxmemory_policy"), policy);
    }
}

#[test]
fn used_memory_for_people() {
    let server = start_server();
    let connection = &mut server.connect("");
    for _ in 0..5 {
        let text = information(connection, "INFO memory");
        check_human(&text, "used_memory");
        check_human(&text, "used_memory_rss");
        check_human(&text, "used_memory_peak");
        run(connection, "DEL key", b":0\r\n");
        set(connection, b"key", &vec![b'x'; MEGABYTE as usize]);
        run(connection, "DEL key", ONE);
    }
}

#[test]
fn memory_of_the_process_and_its_share() {
    let server = start_server();
    let connection = &mut server.connect("");
    let first = information(connection, "INFO memory");
    assert!(number(&first, "used_memory_rss") > MEGABYTE);
    for number in 0..40 {
        let key = format!("key-{number}");
        set(connection, key.as_bytes(), &vec![b'x'; MEGABYTE as usize]);
    }
    wait_until(connection, "INFO memory", |text| {
        number(text, "used_memory_rss") > number(&first, "used_memory_rss") + 20 * MEGABYTE
    });
    let text = information(connection, "INFO memory");
    let share = find(&text, "mem_fragmentation_ratio");
    assert!(is_decimal(share), "mem_fragmentation_ratio is {share:?}");
}

#[test]
fn the_peak_of_the_memory_stays() {
    let server = start_server();
    let connection = &mut server.connect("");
    let read = |connection: &mut Connection| {
        let text = information(connection, "INFO memory");
        let used = number(&text, "used_memory");
        let peak = number(&text, "used_memory_peak");
        assert!(peak >= used, "the peak {peak} is less than {used}");
        (used, peak)
    };
    let (first, _) = read(connection);
    set(connection, b"key", &vec![b'x'; 10 * MEGABYTE as usize]);
    let (full, peak) = read(connection);
    assert!(peak >= first + 9 * MEGABYTE);
    run(connection, "DEL key", ONE);
    wait_until(connection, "INFO memory", |text| {
        number(text, "used_memory") + 8 * MEGABYTE < full
    });
    assert!(read(connection).1 >= peak);
}

#[test]
fn connected_clients() {
    let server = start_server();
    let connection = &mut server.connect("");
    let text = information(connection, "INFO clients");
    assert_eq!(number(&text, "connected_clients"), 1);
    let mut others: Vec<_> = (0..10).map(|_| server.connect("")).collect();
    for other in &mut others {
        run(other, "PING", b"+PONG\r\n");
    }
    let text = information(connection, "INFO clients");
    assert_eq!(number(&text, "connected_clients"), 11);
    others.truncate(3);
    wait_until(connection, "INFO clients", |text| {
        number(text, "connected_clients") == 4
    });
}

#[test]
fn blocked_clients_are_connected_too() {
    let server = start_server();
    let connection = &mut server.connect("");
    let mut others: Vec<_> = (0..3).map(|_| server.connect("")).collect();
    for other in &mut others {
        other.send(&request(&[b"BLPOP", b"list", b"0"]));
    }
    let has = |connected, blocked| {
        move |text: &str| {
            let counts = ["connected_clients", "blocked_clients"].map(|name| number(text, name));
            counts == [connected, blocked]
        }
    };
    wait_until(connection, "INFO clients", has(4, 3));
    run(connection, "RPUSH list a", ONE);
    wait_until(connection, "INFO clients", has(4, 2));
    drop(others);
    wait_until(connection, "INFO clients", has(1, 0));
}

#[test]
fn keyspace_without_keys() {
    let server = start_server();
    let connection = &mut server.connect("");
    for name in ["keyspace", "KEYSPACE", "Keyspace"] {
        let text = information(connection, &format!("INFO {name}"));
        assert_eq!(text, "# Keyspace\r\n");
    }
    run(connection, "SET key v", OK);
    check_keyspace(connection, &[("db0", 1, 0)]);
    run(connection, "DEL key", ONE);
    check_keyspace(connection, &[]);
}

#[test]
fn keyspace_counts_keys_and_end_times() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "SET one v", OK);
    run(connection, "SET two v EX 1000", OK);
    check_keyspace(connection, &[("db0", 2, 1)]);
    run(connection, "RPUSH three a b c", b":3\r\n");
    run(connection, "EXPIRE three 1000", ONE);
    check_keyspace(connection, &[("db0", 3, 2)]);
    run(connection, "PERSIST three", ONE);
    check_keyspace(connection, &[("db0", 3, 1)]);
    run(connection, "SET two w", OK);
    check_keyspace(connection, &[("db0", 3, 0)]);
    run(connection, "EXPIRE one 1000", ONE);
    run(connection, "RENAME one three", OK);
    check_keyspace(connection, &[("db0", 2, 1)]);
    run(connection, "SET two w PX 1", OK);
    wait_until(connection, "INFO keyspace", |text| {
        text.contains("db0:keys=1,expires=1,")
    });
    run(connection, "DEL three", ONE);
    check_keyspace(connection, &[]);
}

#[test]
fn keyspace_of_several_databases() {
    let server = start_server();
    let connection = &mut server.connect("");
    for (database, line) in [(10, "SET a v"), (3, "SET a v EX 1000"), (0, "SET a v")] {
        run(connection, &format!("SELECT {database}"), OK);
        run(connection, line, OK);
    }
    run(connection, "SET b v", OK);
    check_keyspace(connection, &[("db0", 2, 0), ("db3", 1, 1), ("db10", 1, 0)]);
    run(connection, "SWAPDB 0 3", OK);
    run(connection, "MOVE a 5", ONE);
    check_keyspace(connection, &[("db3", 2, 0), ("db5", 1, 1), ("db10", 1, 0)]);
    run(connection, "SELECT 3", OK);
    run(connection, "FLUSHDB", OK);
    check_keyspace(connection, &[("db5", 1, 1), ("db10", 1, 0)]);
    run(connection, "FLUSHALL", OK);
    check_keyspace(connection, &[]);
}

#[test]
fn the_process_and_its_port() {
    let server = start_server();
    let connection = &mut server.connect("");
    let text = information(connection, "INFO server");
    let port = number(&text, "tcp_port");
    assert_eq!(port, u64::from(server.port()));
    let id = number(&text, "process_id");
    let command = fs::read_to_string(format!("/proc/{id}/cmdline")).unwrap();
    assert!(command.contains(&port.to_string()), "{id} is {command:?}");
}

#[test]
fn uptime() {
    let begin = Instant::now();
    let server = start_server();
    let connection = &mut server.connect("");
    let text = information(connection, "INFO server");
    let first = number(&text, "uptime_in_seconds");
    assert!(first <= begin.elapsed().as_secs() + 1);
    assert_eq!(number(&text, "uptime_in_days"), 0);
    wait_until(connection, "INFO server", |text| {
        number(text, "uptime_in_seconds") > first
    });
    let text = information(connection, "INFO server");
    let last = number(&text, "uptime_in_seconds");
    assert!(last <= begin.elapsed().as_secs() + 1);
}

#[test]
fn info_shows_all_sections_in_order() {
    let server = start_server();
    let connection = &mut server.connect("");
    for line in [
        "INFO",
        "info",
        "INFO default",
        "INFO DEFAULT",
        "INFO all",
        "INFO All",
        "INFO everything",
        "INFO server all",
        "INFO nope default",
    ] {
        let text = information(connection, line);
        assert_eq!(headers(&text), SECTIONS, "{line}");
        for header in &SECTIONS[1..] {
            let after_an_empty_line = format!("\r\n\r\n{header}\r\n");
            assert!(text.contains(&after_an_empty_line), "{line}: {text:?}");
        }
    }
}

#[test]
fn info_shows_only_the_chosen_sections() {
    let server = start_server();
    let connection = &mut server.connect("");
    for (line, wanted) in [
        ("INFO stats", &["# Stats"][..]),
        ("INFO STATS", &["# Stats"]),
        ("INFO sTaTs", &["# Stats"]),
        ("INFO stats stats", &["# Stats"]),
        ("INFO nope stats", &["# Stats"]),
        ("INFO nope", &[]),
        ("INFO server stats", &["# Server", "# Stats"]),
        ("INFO keyspace STATS", &["# Stats", "# Keyspace"]),
        (
            "INFO keyspace memory nope clients",
            &["# Clients", "# Memory", "# Keyspace"],
        ),
    ] {
        let text = information(connection, line);
        let shown: Vec<_> = text.lines().filter(|line| line.starts_with('#')).collect();
        assert_eq!(shown, wanted, "{line}");
        assert_eq!(text.is_empty(), wanted.is_empty(), "{line}");
    }
}

#[test]
fn info_inside_transactions_and_scripts_and_in_resp3() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "SET key v", OK);
    run(connection, "MULTI", OK);
    run(connection, "INFO keyspace", QUEUED);
    run(connection, "INFO stats", QUEUED);
    run(connection, "EXEC", b"*2\r\n");
    let start = "# Keyspace\r\ndb0:keys=1,expires=0,avg_ttl=0";
    let text = read_text(connection);
    assert!(text.starts_with(start), "{text:?}");
    number(&read_text(connection), "keyspace_hits");
    let script = b"return redis.call('INFO', 'keyspace')";
    connection.send(&request(&[b"EVAL", script, b"0"]));
    let text = read_text(connection);
    assert!(text.starts_with(start), "{text:?}");
    run(connection, "FLUSHALL", OK);
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"the-reply"]));
    let mut reply = Vec::new();
    while !reply.ends_with(b"$9\r\nthe-reply\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    run(
        connection,
        "INFO keyspace",
        b"=16\r\ntxt:# Keyspace\r\n\r\n",
    );
}
