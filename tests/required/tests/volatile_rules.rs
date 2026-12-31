use std::ops::Range;
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{
    Connection, OK, OwnServer, array, count_present, exchange, key, request, run, set_many,
    start_server, start_server_with,
};

const RULES: [&str; 2] = ["volatile-lru", "volatile-ttl"];
const OUT_OF_MEMORY: &[u8] = b"-OOM command not allowed when used memory > 'maxmemory'.\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ONE: &[u8] = b":1\r\n";
const LIMIT: Duration = Duration::from_secs(30);
const PAUSE: Duration = Duration::from_millis(10);
const TICK: Duration = Duration::from_millis(1200);
const BATCH: usize = 100;
const SIZE: usize = 1000;
const HALF: usize = 4000;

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

fn send_all(connection: &mut Connection, steps: impl Iterator<Item = (Vec<u8>, Vec<u8>)>) {
    let steps: Vec<_> = steps.collect();
    for batch in steps.chunks(BATCH) {
        let (requests, replies): (Vec<_>, Vec<_>) = batch.iter().cloned().unzip();
        exchange(connection, &requests.concat(), &replies.concat());
    }
}

fn set_ending(connection: &mut Connection, name: &str, numbers: Range<usize>, seconds: usize) {
    let (value, seconds) = ([b'v'; SIZE], seconds.to_string());
    let set = |number| {
        let words = [
            b"SET",
            &*key(name, number),
            &value,
            b"EX",
            seconds.as_bytes(),
        ];
        (request(&words), OK.to_vec())
    };
    send_all(connection, numbers.map(set));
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
    let (_server, mut connection) = start_with("noeviction", "0");
    for (rule, shown) in [
        ("volatile-lru", "volatile-lru"),
        ("volatile-ttl", "volatile-ttl"),
        ("Volatile-LRU", "volatile-lru"),
        ("VOLATILE-TTL", "volatile-ttl"),
        ("allkeys-lru", "allkeys-lru"),
    ] {
        choose(&mut connection, rule);
        expect_rule(&mut connection, shown);
    }
}

#[test]
fn chosen_at_the_start() {
    for rule in ["volatile-lru", "volatile-ttl", "noeviction", "allkeys-lru"] {
        let server = start_server_with(&["--maxmemory-policy", rule], &[("MAX_MEMORY", "50mb")]);
        expect_rule(&mut server.connect(""), rule);
    }
}

#[test]
fn keys_without_an_expiry_stay() {
    const PLAIN: usize = 2000;
    const ENDING: usize = 12_000;
    for rule in RULES {
        let (_server, mut connection) = start_with(rule, "8mb");
        set_many(&mut connection, "plain", 0..PLAIN, SIZE);
        set_ending(&mut connection, "ending", 0..ENDING, 5000);
        assert_eq!(count_present(&mut connection, "plain", 0..PLAIN), PLAIN);
        let left = count_present(&mut connection, "ending", 0..ENDING);
        assert!((500..ENDING - 500).contains(&left), "{left} are left");
        let evicted = information(&mut connection, "stats", "evicted_keys");
        assert_eq!(evicted, (ENDING - left).to_string());
    }
}

#[test]
fn few_keys_with_an_expiry_among_many() {
    const PLAIN: usize = 20_000;
    for rule in RULES {
        let (_server, mut connection) = start_with(rule, "1gb");
        set_many(&mut connection, "plain", 0..PLAIN, 10);
        set_ending(&mut connection, "ending", 0..200, 5000);
        set_limit(&mut connection, "1");
        wait_for_size(&mut connection, PLAIN);
        assert_eq!(count_present(&mut connection, "plain", 0..PLAIN), PLAIN);
        run(&mut connection, "SET new v", OUT_OF_MEMORY);
    }
}

#[test]
fn keys_used_just_now_stay() {
    let (_server, mut connection) = start_with("volatile-ttl", "16mb");
    choose(&mut connection, "volatile-lru");
    set_ending(&mut connection, "used", 0..HALF, 1000);
    set_ending(&mut connection, "unused", 0..HALF, 5000);
    sleep(TICK);
    let read = |number| {
        (
            request(&[b"STRLEN", &key("used", number)]),
            b":1000\r\n".to_vec(),
        )
    };
    send_all(&mut connection, (0..HALF).map(read));
    sleep(TICK);
    set_ending(&mut connection, "new", 0..2 * HALF, 3000);
    expect_first_gone(&mut connection, "unused", "used");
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

fn expect_keys_read_between_removals(rule: &str) {
    const FIRST: usize = 6500;
    let (_server, mut connection) = start_with(rule, "16mb");
    set_ending(&mut connection, "used", 0..HALF, 5000);
    set_ending(&mut connection, "unused", 0..HALF, 5000);
    sleep(TICK);
    set_ending(&mut connection, "new", 0..FIRST, 5000);
    let kept = count_present(&mut connection, "used", 0..HALF);
    read_all(&mut connection, "used");
    sleep(TICK);
    set_ending(&mut connection, "new", FIRST..FIRST + 2000, 5000);
    let lost = kept - count_present(&mut connection, "used", 0..HALF);
    let gone = HALF - count_present(&mut connection, "unused", 0..HALF);
    assert!(gone > 300 && gone > 3 * lost, "{gone} and {lost} are gone");
}

#[test]
fn keys_read_between_removals_stay() {
    scope(|scope| {
        for rule in ["allkeys-lru", "volatile-lru"] {
            scope.spawn(move || expect_keys_read_between_removals(rule));
        }
    });
}

#[test]
fn keys_that_end_late_stay() {
    let (_server, mut connection) = start_with("volatile-lru", "16mb");
    choose(&mut connection, "volatile-ttl");
    set_ending(&mut connection, "late", 0..HALF, 1000);
    set_ending(&mut connection, "soon", 0..HALF, 1500);
    let expire = |number| {
        (
            request(&[b"EXPIRE", &key("late", number), b"2900"]),
            ONE.to_vec(),
        )
    };
    send_all(&mut connection, (0..HALF).map(expire));
    set_ending(&mut connection, "new", 0..2 * HALF, 100_000);
    expect_first_gone(&mut connection, "soon", "late");
}

#[test]
fn refused_when_only_keys_without_an_expiry_are_left() {
    for rule in RULES {
        let (_server, mut connection) = start_with(rule, "1gb");
        run(&mut connection, "MSET a v b v", OK);
        set_ending(&mut connection, "ending", 0..100, 5000);
        run(&mut connection, "SET kept v EX 5000", OK);
        run(&mut connection, "PERSIST kept", ONE);
        run(&mut connection, "EXPIRE b 5000", ONE);
        set_limit(&mut connection, "1");
        wait_for_size(&mut connection, 2);
        run(&mut connection, "EXISTS a kept", b":2\r\n");
        run(&mut connection, "SET new v", OUT_OF_MEMORY);
        run(&mut connection, "SET new v EX 5000", OUT_OF_MEMORY);
        run(&mut connection, "GET a", b"$1\r\nv\r\n");
        run(&mut connection, "DEL a", ONE);
        run(&mut connection, "SET new v", OUT_OF_MEMORY);
        set_limit(&mut connection, "0");
        run(&mut connection, "SET new v", OK);
    }
}

#[test]
fn rule_changed_while_the_server_runs() {
    for rule in RULES {
        let (_server, mut connection) = start_with("noeviction", "1gb");
        set_many(&mut connection, "plain", 0..100, SIZE);
        set_ending(&mut connection, "ending", 0..100, 5000);
        set_limit(&mut connection, "1");
        run(&mut connection, "SET new v", OUT_OF_MEMORY);
        run(&mut connection, "DBSIZE", b":200\r\n");
        choose(&mut connection, rule);
        wait_for_size(&mut connection, 100);
        assert_eq!(count_present(&mut connection, "plain", 0..100), 100);
        run(&mut connection, "SET new v", OUT_OF_MEMORY);
        choose(&mut connection, "allkeys-lru");
        wait_for_size(&mut connection, 0);
    }
}

#[test]
fn several_databases() {
    for rule in RULES {
        let (_server, mut connection) = start_with(rule, "1gb");
        for database in [0, 3, 9] {
            run(&mut connection, &format!("SELECT {database}"), OK);
            set_many(&mut connection, "plain", 0..50, SIZE);
            set_ending(&mut connection, "ending", 0..50, 5000);
        }
        set_limit(&mut connection, "1");
        for database in [0, 3, 9] {
            run(&mut connection, &format!("SELECT {database}"), OK);
            wait_for_size(&mut connection, 50);
            assert_eq!(count_present(&mut connection, "plain", 0..50), 50);
        }
        run(&mut connection, "SET new v", OUT_OF_MEMORY);
    }
}

#[test]
fn databases_swapped_and_emptied() {
    let (_server, mut connection) = start_with("volatile-lru", "8mb");
    set_ending(&mut connection, "ending", 0..8000, 5000);
    run(&mut connection, "SWAPDB 0 1", OK);
    set_many(&mut connection, "plain", 0..3000, SIZE);
    run(&mut connection, "DBSIZE", b":3000\r\n");
    run(&mut connection, "FLUSHALL SYNC", OK);
    let value = [b'v'; SIZE];
    let stored = (0..12_000).take_while(|number| {
        let words = [&b"SET"[..], &key("plain", *number), &value];
        ask(&mut connection, &words).as_bytes() == OK
    });
    let stored = stored.count();
    assert!((3000..12_000).contains(&stored), "{stored} are stored");
    wait_for_size(&mut connection, stored);
}

#[test]
fn hashes_with_fields_that_expire() {
    for rule in RULES {
        let (_server, mut connection) = start_with(rule, "1gb");
        for key in ["fields", "both"] {
            run(&mut connection, &format!("HSET {key} f v g v"), b":2\r\n");
            let line = format!("HEXPIRE {key} 5000 FIELDS 1 f");
            run(&mut connection, &line, b"*1\r\n:1\r\n");
        }
        run(&mut connection, "EXPIRE both 5000", ONE);
        set_limit(&mut connection, "1");
        wait_for_size(&mut connection, 1);
        run(&mut connection, "HLEN fields", b":2\r\n");
        run(&mut connection, "SET new v", OUT_OF_MEMORY);
    }
}

#[test]
fn replicas_remove_the_same_keys() {
    for rule in RULES {
        let (server, mut connection) = start_with(rule, "1gb");
        let port = server.port().to_string();
        let replica = start_server_with(&["--replicaof", "127.0.0.1", &port], &[]);
        let mut reader = replica.connect("replica: ");
        set_many(&mut connection, "plain", 0..100, SIZE);
        set_ending(&mut connection, "ending", 0..100, 5000);
        wait_for_size(&mut reader, 200);
        set_limit(&mut connection, "1");
        wait_for_size(&mut connection, 100);
        wait_for_size(&mut reader, 100);
        assert_eq!(count_present(&mut reader, "plain", 0..100), 100);
    }
}

#[test]
fn transactions_and_scripts_when_nothing_can_go() {
    let script = b"return redis.call('SET', KEYS[1], 'v')";
    let eval: [&[u8]; 4] = [b"EVAL", script, b"1", b"new"];
    for rule in RULES {
        let (_server, mut connection) = start_with(rule, "1gb");
        run(&mut connection, "SET a v", OK);
        set_limit(&mut connection, "1");
        run(&mut connection, "MULTI", OK);
        run(&mut connection, "GET a", QUEUED);
        run(&mut connection, "SET new v", OUT_OF_MEMORY);
        run(&mut connection, "EXEC", ABORTED);
        let reply = ask(&mut connection, &eval);
        assert!(reply.starts_with("-OOM "), "{reply:?}");
        run(&mut connection, "DBSIZE", ONE);
    }
}

#[test]
fn transactions_and_scripts_when_keys_can_go() {
    let script = b"for number = 1, 12000 do \
        redis.call('SET', 'script:' .. number, string.rep('v', 1000)) end return 1";
    for rule in RULES {
        let (_server, mut connection) = start_with(rule, "8mb");
        set_ending(&mut connection, "ending", 0..10_000, 5000);
        run(&mut connection, "MULTI", OK);
        run(&mut connection, "SET one v", QUEUED);
        run(&mut connection, "SET two v", QUEUED);
        run(&mut connection, "EXEC", b"*2\r\n+OK\r\n+OK\r\n");
        exchange(&mut connection, &request(&[b"EVAL", script, b"0"]), ONE);
        wait_for_size(&mut connection, 12_002);
        run(&mut connection, "SET new v", OUT_OF_MEMORY);
    }
}
