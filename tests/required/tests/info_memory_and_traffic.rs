use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use support::{Connection, OK, request, run, set, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);

fn read_text(connection: &mut Connection, words: &[&[u8]]) -> String {
    connection.send(&request(words));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn information(connection: &mut Connection) -> String {
    read_text(connection, &[b"INFO", b"everything"])
}

fn find<'a>(text: &'a str, name: &str) -> &'a str {
    let mut fields = text.lines().filter_map(|line| line.split_once(':'));
    let found = fields.find(|(field, _)| *field == name);
    found.unwrap_or_else(|| panic!("no {name} in {text}")).1
}

fn number(text: &str, name: &str) -> i64 {
    let value = find(text, name);
    let number = value.parse();
    number.unwrap_or_else(|_| panic!("{name} is {value:?}"))
}

const MEGABYTE: i64 = 1024 * 1024;
const PONG: &[u8] = b"+PONG\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const FIXED: [(&str, &str); 7] = [
    ("arch_bits", "64"),
    ("async_loading", "0"),
    ("aof_rewrite_scheduled", "0"),
    ("aof_last_rewrite_time_sec", "-1"),
    ("aof_current_rewrite_time_sec", "-1"),
    ("io_threads_active", "0"),
    ("mem_aof_buffer", "0"),
];

fn decimal(text: &str, name: &str) -> f64 {
    let value = find(text, name).trim_end_matches('%');
    let (_, rest) = value.split_once('.').expect(value);
    assert_eq!(rest.len(), 2, "{name} is {value:?}");
    value.parse().expect(value)
}

fn wait_until(connection: &mut Connection, what: &str, is_right: impl Fn(&str) -> bool) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let text = information(connection);
        if is_right(&text) {
            return;
        }
        assert!(Instant::now() < deadline, "{what}: {text}");
        sleep(PAUSE);
    }
}

fn is_near(one: f64, other: f64) -> bool {
    (one - other).abs() <= 0.011
}

#[test]
fn the_server_and_the_machine() {
    let server = start_server();
    let connection = &mut server.connect("");
    let text = information(connection);
    for (name, value) in FIXED {
        assert_eq!(find(&text, name), value, "{name}");
    }
    assert_eq!(find(&text, "multiplexing_api"), "epoll");
    assert!(find(&text, "executable").starts_with('/'), "{text}");
    let allocator = find(&text, "mem_allocator");
    let version = allocator.strip_prefix("jemalloc-").expect(allocator);
    let is_number = |part: &str| part.parse::<u32>().is_ok();
    assert!(version.split('.').all(is_number), "{allocator}");
    for name in ["used_cpu_sys_children", "used_cpu_user_children"] {
        assert!(find(&text, name).parse::<f64>().unwrap() >= 0.0);
    }
    let machine = fs::read_to_string("/proc/meminfo").unwrap();
    let total = find(&machine, "MemTotal").trim().trim_end_matches(" kB");
    let total = total.parse::<i64>().unwrap() * 1024;
    assert_eq!(number(&text, "total_system_memory"), total);
    assert!(find(&text, "total_system_memory_human").ends_with(['M', 'G', 'T']));
}

#[test]
fn the_time_of_the_server() {
    let server = start_server();
    let connection = &mut server.connect("");
    let now = || SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    for _ in 0..3 {
        let start = now().as_micros() as i64;
        let time = number(&information(connection), "server_time_usec");
        let slack = 1_000_000;
        assert!((start - slack..=now().as_micros() as i64 + slack).contains(&time));
        sleep(PAUSE);
    }
}

#[test]
fn the_memory_of_the_data_and_the_rest() {
    let server = start_server();
    let connection = &mut server.connect("");
    let before = information(connection);
    let mut writer = server.connect("writer: ");
    set(&mut writer, b"large", &vec![b'x'; 20 * MEGABYTE as usize]);
    drop(writer);
    let most = number(&before, "used_memory_overhead") + MEGABYTE;
    wait_until(connection, "the end of the writer", |text| {
        number(text, "used_memory_overhead") < most
    });
    let after = information(connection);
    for text in [&before, &after] {
        let [used, overhead, start, data] = [
            "used_memory",
            "used_memory_overhead",
            "used_memory_startup",
            "used_memory_dataset",
        ]
        .map(|name| number(text, name));
        assert!(start > 0 && start <= overhead, "{text}");
        assert_eq!(data, used - overhead, "{text}");
        let part = 100.0 * data as f64 / (used - start) as f64;
        assert!(is_near(decimal(text, "used_memory_dataset_perc"), part));
    }
    let grown = |name| number(&after, name) - number(&before, name);
    assert!(grown("used_memory_dataset") >= 19 * MEGABYTE, "{after}");
    assert!(grown("used_memory_overhead") < MEGABYTE, "{after}");
    assert!(decimal(&after, "used_memory_dataset_perc") > 80.0);
    let [used, peak] = ["used_memory", "used_memory_peak"].map(|name| number(&after, name));
    let part = 100.0 * used as f64 / peak as f64;
    assert!((decimal(&after, "used_memory_peak_perc") - part).abs() < 2.0);
    run(connection, "DEL large", b":1\r\n");
    wait_until(connection, "the peak", |text| {
        decimal(text, "used_memory_peak_perc") < 50.0
    });
}

#[test]
fn the_memory_of_the_allocator() {
    let server = start_server();
    let connection = &mut server.connect("");
    for size in [1, 20] {
        set(
            connection,
            b"large",
            &vec![b'x'; (size * MEGABYTE) as usize],
        );
        sleep(Duration::from_millis(300));
        let text = information(connection);
        let [allocated, active, resident] = [
            "allocator_allocated",
            "allocator_active",
            "allocator_resident",
        ]
        .map(|name| number(&text, name));
        assert!(allocated > size * MEGABYTE, "{text}");
        assert_eq!(number(&text, "allocator_frag_bytes"), active - allocated);
        assert_eq!(number(&text, "allocator_rss_bytes"), resident - active);
        let ratios = [
            ("allocator_frag_ratio", active, allocated),
            ("allocator_rss_ratio", resident, active),
        ];
        for (name, one, other) in ratios {
            let ratio = one as f64 / other as f64;
            assert!(is_near(decimal(&text, name), ratio), "{name}: {text}");
        }
        decimal(&text, "rss_overhead_ratio");
        number(&text, "rss_overhead_bytes");
        number(&text, "mem_fragmentation_bytes");
    }
}

#[test]
fn the_memory_of_clients() {
    let server = start_server();
    let connection = &mut server.connect("");
    let mut other = server.connect("other: ");
    let text = information(connection);
    assert!(number(&text, "mem_clients_normal") < MEGABYTE);
    assert_eq!(number(&text, "mem_clients_slaves"), 0);
    assert_eq!(number(&text, "mem_replication_backlog"), 0);
    run(&mut other, "MULTI", OK);
    let value = vec![b'x'; 2 * MEGABYTE as usize];
    other.send(&request(&[b"SET", b"key", &value]));
    other.expect_reply(QUEUED);
    wait_until(connection, "a queued value", |text| {
        number(text, "mem_clients_normal") > 2 * MEGABYTE
    });
    run(&mut other, "DISCARD", OK);
    wait_until(connection, "no queued value", |text| {
        number(text, "mem_clients_normal") < 2 * MEGABYTE
    });
}

#[test]
fn reads_and_writes_of_sockets() {
    let server = start_server();
    let connection = &mut server.connect("");
    let count = |connection: &mut Connection| {
        let text = information(connection);
        ["total_reads_processed", "total_writes_processed"].map(|name| number(&text, name))
    };
    let first = count(connection);
    for _ in 0..50 {
        run(connection, "PING", PONG);
    }
    let second = count(connection);
    for (first, second) in first.into_iter().zip(second) {
        assert!((50..100).contains(&(second - first)), "{first} {second}");
    }
    connection.send(&request(&[b"PING"]).repeat(1000));
    connection.expect_reply(&PONG.repeat(1000));
    let third = count(connection);
    for (second, third) in second.into_iter().zip(third) {
        assert!((1..500).contains(&(third - second)), "{second} {third}");
    }
    run(connection, "CONFIG RESETSTAT", OK);
    assert!(count(connection).iter().all(|count| *count < 10));
}

#[test]
fn bytes_of_each_second() {
    let server = start_server();
    let connection = &mut server.connect("");
    let value = vec![b'x'; 4 * MEGABYTE as usize];
    let [input, output] = ["instantaneous_input_kbps", "instantaneous_output_kbps"];
    set(connection, b"large", &value);
    wait_until(connection, "input", |text| decimal(text, input) > 1000.0);
    assert!(decimal(&information(connection), output) < 1000.0);
    wait_until(connection, "no input", |text| decimal(text, input) < 1000.0);
    support::get(connection, b"large", &support::bulk(&value));
    wait_until(connection, "output", |text| decimal(text, output) > 1000.0);
    assert!(decimal(&information(connection), input) < 1000.0);
    wait_until(connection, "no output", |text| {
        decimal(text, output) < 1000.0
    });
}

#[test]
fn saves_are_counted() {
    let server = start_server();
    let connection = &mut server.connect("");
    assert_eq!(number(&information(connection), "rdb_saves"), 0);
    run(connection, "SAVE", OK);
    assert_eq!(number(&information(connection), "rdb_saves"), 1);
    run(connection, "BGSAVE", b"+Background saving started\r\n");
    wait_until(connection, "a second save", |text| {
        number(text, "rdb_saves") == 2 && number(text, "rdb_bgsave_in_progress") == 0
    });
    run(connection, "CONFIG RESETSTAT", OK);
    assert_eq!(number(&information(connection), "rdb_saves"), 0);
}

#[test]
fn clients_that_subscribe_or_watch() {
    let server = start_server();
    let connection = &mut server.connect("");
    let mut others = ["one: ", "two: ", "three: "].map(|name| server.connect(name));
    let names = [
        "pubsub_clients",
        "pubsubshard_channels",
        "watching_clients",
        "pubsub_channels",
    ];
    let expect = |connection: &mut Connection, wanted: [i64; 4]| {
        wait_until(connection, &format!("{wanted:?}"), |text| {
            names.map(|name| number(text, name)) == wanted
        });
    };
    expect(connection, [0; 4]);
    let [one, two, three] = &mut others;
    run(
        one,
        "SUBSCRIBE a",
        b"*3\r\n$9\r\nsubscribe\r\n$1\r\na\r\n:1\r\n",
    );
    expect(connection, [1, 0, 0, 1]);
    for (number, name) in ["b", "c"].iter().enumerate() {
        let reply = format!(
            "*3\r\n$10\r\nssubscribe\r\n$1\r\n{name}\r\n:{}\r\n",
            number + 1
        );
        run(two, &format!("SSUBSCRIBE {name}"), reply.as_bytes());
    }
    expect(connection, [2, 2, 0, 1]);
    run(three, "WATCH a b", OK);
    expect(connection, [2, 2, 1, 1]);
    run(three, "UNWATCH", OK);
    expect(connection, [2, 2, 0, 1]);
    drop(others);
    expect(connection, [0; 4]);
}
