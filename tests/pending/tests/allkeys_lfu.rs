use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, OwnServer, array, count_present, exchange, key, request, run, set_many,
    start_server, start_server_with,
};

const NO_IDLE_TIME: &[u8] = b"-ERR An LFU maxmemory policy is selected, idle time not tracked. \
    Please note that when switching between policies at runtime LRU and LFU data \
    will take some time to adjust.\r\n";
const NO_FREQUENCY: &[u8] = b"-ERR An LFU maxmemory policy is not selected, access frequency not \
    tracked. Please note that when switching between policies at runtime LRU and LFU data will \
    take some time to adjust.\r\n";
const NOTHING: &[u8] = b"$-1\r\n";
const ONE: &[u8] = b":1\r\n";
const LIMIT: Duration = Duration::from_secs(30);
const HALF_A_MINUTE: Duration = Duration::from_secs(30);
const PAUSE: Duration = Duration::from_millis(10);
const TICK: Duration = Duration::from_millis(1200);
const BATCH: usize = 100;
const SIZE: usize = 1000;
const HALF: usize = 4000;
const READS: usize = 20;
const TRIES: usize = 3;

fn start_with(rule: &str, limit: &str) -> (OwnServer, Connection) {
    let server = start_server();
    let mut connection = server.connect("");
    choose(&mut connection, rule);
    set_limit(&mut connection, limit);
    (server, connection)
}

fn choose(connection: &mut Connection, rule: &str) {
    run(
        connection,
        &format!("CONFIG SET maxmemory-policy {rule}"),
        OK,
    );
}

fn set_limit(connection: &mut Connection, limit: &str) {
    run(connection, &format!("CONFIG SET maxmemory {limit}"), OK);
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap()
}

fn ask(connection: &mut Connection, words: &[&[u8]]) -> String {
    connection.send(&request(words));
    read_line(connection)
}

fn information(connection: &mut Connection, section: &str, field: &str) -> String {
    let start = ask(connection, &[b"INFO", section.as_bytes()]);
    let length: usize = start[1..].trim_end().parse().unwrap();
    let text = String::from_utf8(connection.receive_exactly(length + 2)).unwrap();
    let mut fields = text.lines().filter_map(|line| line.split_once(':'));
    fields.find(|(name, _)| *name == field).unwrap().1.into()
}

fn frequency(connection: &mut Connection, key: &str) -> usize {
    let reply = ask(connection, &[b"OBJECT", b"FREQ", key.as_bytes()]);
    let number = reply.strip_prefix(':').map(|rest| rest.trim_end().parse());
    number
        .and_then(Result::ok)
        .unwrap_or_else(|| panic!("the frequency of {key} is {reply:?}"))
}

/// A minute that ends between two commands lowers a count by one.
fn expect_frequency(
    connection: &mut Connection,
    expected: usize,
    prepare: impl Fn(&mut Connection),
) {
    let mut found = Vec::new();
    for _ in 0..TRIES {
        prepare(connection);
        found.push(frequency(connection, "key"));
        if found.last() == Some(&expected) {
            return;
        }
    }
    panic!("the frequency is {found:?} and not {expected}");
}

fn restore(connection: &mut Connection, frequency: &str) {
    run(connection, "SET dumped v", OK);
    let start = ask(connection, &[b"DUMP", b"dumped"]);
    let length: usize = start[1..].trim_end().parse().unwrap();
    let dumped = connection.receive_exactly(length + 2);
    let words: [&[u8]; 7] = [
        b"RESTORE",
        b"key",
        b"0",
        &dumped[..length],
        b"REPLACE",
        b"FREQ",
        frequency.as_bytes(),
    ];
    exchange(connection, &request(&words), OK);
}

fn read_all(connection: &mut Connection, name: &str) {
    for start in (0..HALF).step_by(BATCH) {
        let questions =
            (start..start + BATCH).map(|number| request(&[b"STRLEN", &key(name, number)]));
        connection.send(&questions.collect::<Vec<_>>().concat());
        for _ in 0..BATCH {
            read_line(connection);
        }
    }
}

fn wait_for_size(connection: &mut Connection, size: usize) {
    let end = Instant::now() + LIMIT;
    let expected = format!(":{size}\r\n");
    loop {
        let found = ask(connection, &[b"DBSIZE"]);
        if found == expected {
            return;
        }
        assert!(Instant::now() < end, "{found:?} and not {expected:?}");
        sleep(PAUSE);
    }
}

fn expect_rule(connection: &mut Connection, rule: &str) {
    let shown = array(&["maxmemory-policy", rule]);
    run(connection, "CONFIG GET maxmemory-policy", &shown);
    let shown = information(connection, "memory", "maxmemory_policy");
    assert_eq!(shown, rule);
}

fn expect_first_gone(connection: &mut Connection, gone: &str, kept: &str) {
    let gone = HALF - count_present(connection, gone, 0..HALF);
    let lost = HALF - count_present(connection, kept, 0..HALF);
    println!("{gone} and {lost} are gone");
    assert!(gone > 300 && gone > 3 * lost, "{gone} and {lost} are gone");
}

#[test]
fn chosen_and_shown() {
    let (_server, mut connection) = start_with("allkeys-lfu", "0");
    expect_rule(&mut connection, "allkeys-lfu");
    choose(&mut connection, "allkeys-lru");
    expect_rule(&mut connection, "allkeys-lru");
    choose(&mut connection, "AllKeys-LFU");
    expect_rule(&mut connection, "allkeys-lfu");
}

#[test]
fn chosen_at_the_start() {
    let arguments = ["--maxmemory-policy", "allkeys-lfu"];
    let server = start_server_with(&arguments, &[("MAX_MEMORY", "50mb")]);
    let mut connection = server.connect("");
    expect_rule(&mut connection, "allkeys-lfu");
    expect_frequency(&mut connection, 5, set_anew);
}

fn if_there(connection: &mut Connection) -> &'static [u8] {
    match &*ask(connection, &[b"EXISTS", b"key"]) {
        ":1\r\n" => ONE,
        _ => b":0\r\n",
    }
}

fn set_anew(connection: &mut Connection) {
    let there = if_there(connection);
    run(connection, "DEL key", there);
    run(connection, "SET key v", OK);
}

#[test]
fn new_keys_start_at_five() {
    let (_server, mut connection) = start_with("allkeys-lfu", "0");
    expect_frequency(&mut connection, 5, set_anew);
    expect_frequency(&mut connection, 5, |connection| {
        restore(connection, "100");
        set_anew(connection);
    });
}

#[test]
fn first_use_counts() {
    let (_server, mut connection) = start_with("allkeys-lfu", "0");
    for (line, reply) in [
        ("GET key", &b"$1\r\nv\r\n"[..]),
        ("STRLEN key", ONE),
        ("SET key v", OK),
        ("TOUCH key", ONE),
    ] {
        println!("{line}");
        expect_frequency(&mut connection, 6, |connection| {
            set_anew(connection);
            run(connection, line, reply);
        });
    }
}

#[test]
fn many_uses_count_more_rarely() {
    let (_server, mut connection) = start_with("allkeys-lfu", "0");
    set_anew(&mut connection);
    let gets = request(&[b"GET", b"key"]).repeat(1000);
    exchange(&mut connection, &gets, &b"$1\r\nv\r\n".repeat(1000));
    let found = frequency(&mut connection, "key");
    assert!((10..40).contains(&found), "the frequency is {found}");
}

#[test]
fn uses_that_are_not_noticed() {
    let (_server, mut connection) = start_with("allkeys-lfu", "0");
    expect_frequency(&mut connection, 5, |connection| {
        set_anew(connection);
        run(connection, "CLIENT NO-TOUCH ON", OK);
        run(connection, "GET key", b"$1\r\nv\r\n");
        run(connection, "CLIENT NO-TOUCH OFF", OK);
    });
    expect_frequency(&mut connection, 5, |connection| {
        set_anew(connection);
        run(connection, "EXISTS key", ONE);
    });
}

#[test]
fn restored_with_a_frequency() {
    let (_server, mut connection) = start_with("allkeys-lfu", "0");
    for (given, expected) in [("0", 0), ("1", 1), ("100", 100), ("255", 255)] {
        expect_frequency(&mut connection, expected, |connection| {
            restore(connection, given);
        });
    }
}

#[test]
fn set_keeps_the_count() {
    let (_server, mut connection) = start_with("allkeys-lfu", "0");
    restore(&mut connection, "100");
    for line in ["SET key other", "SET key v EX 1000", "SET key v XX"] {
        run(&mut connection, line, OK);
        let found = frequency(&mut connection, "key");
        assert!((95..105).contains(&found), "the frequency is {found}");
    }
    restore(&mut connection, "255");
    run(&mut connection, "GET key", b"$1\r\nv\r\n");
    let found = frequency(&mut connection, "key");
    assert!((254..256).contains(&found), "the frequency is {found}");
}

/// The minute ends during only half of the runs, as a whole one would take too long.
#[test]
fn counts_go_down_by_one_a_minute() {
    let (_server, mut connection) = start_with("allkeys-lfu", "0");
    expect_frequency(&mut connection, 100, |connection| {
        restore(connection, "100");
    });
    let end = Instant::now() + HALF_A_MINUTE;
    let mut found = 100;
    while found == 100 && Instant::now() < end {
        sleep(TICK);
        found = frequency(&mut connection, "key");
    }
    println!("the frequency is {found}");
    assert!((99..=100).contains(&found), "the frequency is {found}");
}

#[test]
fn idle_time_or_frequency() {
    let (_server, mut connection) = start_with("allkeys-lfu", "0");
    set_anew(&mut connection);
    run(&mut connection, "OBJECT IDLETIME key", NO_IDLE_TIME);
    run(&mut connection, "OBJECT IDLETIME none", NOTHING);
    run(&mut connection, "OBJECT FREQ none", NOTHING);
    for rule in ["allkeys-lru", "noeviction", "volatile-lru", "volatile-ttl"] {
        choose(&mut connection, rule);
        run(&mut connection, "OBJECT FREQ key", NO_FREQUENCY);
        run(&mut connection, "GET key", b"$1\r\nv\r\n");
        run(&mut connection, "OBJECT IDLETIME key", b":0\r\n");
    }
}

#[test]
fn keys_used_often_stay() {
    let (_server, mut connection) = start_with("allkeys-lfu", "16mb");
    set_many(&mut connection, "often", 0..HALF, SIZE);
    for _ in 0..READS {
        read_all(&mut connection, "often");
    }
    set_many(&mut connection, "once", 0..HALF, SIZE);
    sleep(TICK);
    set_many(&mut connection, "new", 0..2 * HALF, SIZE);
    expect_first_gone(&mut connection, "once", "often");
}

#[test]
fn rule_changed_while_the_server_runs() {
    let (_server, mut connection) = start_with("allkeys-lru", "16mb");
    set_many(&mut connection, "often", 0..HALF, SIZE);
    choose(&mut connection, "allkeys-lfu");
    for _ in 0..READS {
        read_all(&mut connection, "often");
    }
    set_many(&mut connection, "once", 0..HALF, SIZE);
    set_many(&mut connection, "new", 0..2 * HALF, SIZE);
    expect_first_gone(&mut connection, "once", "often");
}

#[test]
fn keys_used_just_now_stay_after_a_change_to_lru() {
    let (_server, mut connection) = start_with("allkeys-lfu", "16mb");
    set_many(&mut connection, "old", 0..HALF, SIZE);
    for _ in 0..READS {
        read_all(&mut connection, "old");
    }
    choose(&mut connection, "allkeys-lru");
    read_all(&mut connection, "old");
    sleep(TICK);
    set_many(&mut connection, "used", 0..HALF, SIZE);
    sleep(TICK);
    set_many(&mut connection, "new", 0..2 * HALF, SIZE);
    expect_first_gone(&mut connection, "old", "used");
}

#[test]
fn all_keys_can_go() {
    let (_server, mut connection) = start_with("allkeys-lfu", "1gb");
    for database in [0, 3, 9] {
        run(&mut connection, &format!("SELECT {database}"), OK);
        set_many(&mut connection, "plain", 0..50, SIZE);
        run(&mut connection, "SET ending v EX 5000", OK);
    }
    set_limit(&mut connection, "1");
    for database in [0, 3, 9] {
        run(&mut connection, &format!("SELECT {database}"), OK);
        wait_for_size(&mut connection, 0);
    }
}

#[test]
fn transactions_and_scripts() {
    let script = b"for number = 1, 12000 do \
        redis.call('SET', 'script:' .. number, string.rep('v', 1000)) end return 1";
    let (_server, mut connection) = start_with("allkeys-lfu", "8mb");
    set_many(&mut connection, "plain", 0..10_000, SIZE);
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "SET one v", b"+QUEUED\r\n");
    run(&mut connection, "EXEC", b"*1\r\n+OK\r\n");
    let reply = ask(&mut connection, &[b"EVAL", script, b"0"]);
    assert!(reply == ":1\r\n" || reply.contains("OOM"), "{reply:?}");
    run(&mut connection, "SET new v", OK);
}
