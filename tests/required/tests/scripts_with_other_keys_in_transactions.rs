use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::{scope, sleep};
use std::time::Duration;
use support::{Connection, OK, exchange, get, request, run, start_cluster, start_server};

const ROUNDS: usize = 150;
const CLIENTS: usize = 6;
const CHOICE: usize = 16;
const LONG: &str = "local start = os.clock() while os.clock() - start < tonumber(ARGV[1]) do end \
    return redis.call('INCR', KEYS[1])";

fn words(name: &str, script: &str, keys: &[&str], values: &[&str]) -> Vec<u8> {
    let count = keys.len().to_string();
    let words = [&[name, script, &count], keys, values].concat();
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    request(&words)
}

fn eval(script: &str, keys: &[&str], values: &[&str]) -> Vec<u8> {
    words("EVAL", script, keys, values)
}

fn transaction(requests: &[Vec<u8>]) -> Vec<u8> {
    let sent = [&[request(&[b"MULTI"])], requests, &[request(&[b"EXEC"])]].concat();
    sent.concat()
}

fn expect_all(connection: &mut Connection, requests: &[Vec<u8>], replies: &str) {
    let queued = "+QUEUED\r\n".repeat(requests.len());
    let count = requests.len();
    let expected = format!("+OK\r\n{queued}*{count}\r\n{replies}");
    exchange(connection, &transaction(requests), expected.as_bytes());
}

fn find_served(clients: &mut Vec<Connection>, text: &str) -> Connection {
    for client in clients.iter_mut() {
        client.send(&request(&[b"ECHO", text.as_bytes()]));
    }
    loop {
        for place in 0..clients.len() {
            let (reply, _) = clients[place].receive_for(Duration::from_millis(10));
            if String::from_utf8_lossy(&reply).contains(text) {
                return clients.remove(place);
            }
        }
    }
}

#[test]
fn a_script_waits_for_a_key_after_a_change() {
    let server = start_server();
    let mut long = server.connect("a long script: ");
    let clients = (0..CHOICE).map(|number| server.connect(&format!("client {number}: ")));
    let mut clients: Vec<_> = clients.collect();
    let both = "for _, key in ipairs({KEYS[1], KEYS[2], ARGV[1]}) do redis.call('INCR', key) end \
        return redis.call('GET', ARGV[1])";
    exchange(&mut long, &eval(LONG, &["busy"], &["0"]), b":1\r\n");
    long.send(&eval(LONG, &["busy"], &["1.5"]));
    sleep(Duration::from_millis(250));
    let mut straying = find_served(&mut clients, "first");
    straying.send(&transaction(&[eval(both, &["one", "two"], &["busy"])]));
    sleep(Duration::from_millis(250));
    let mut whole = find_served(&mut clients, "second");
    whole.send(&transaction(&[
        request(&[b"KEYS", b"none"]),
        request(&[b"EXISTS", b"one", b"two"]),
    ]));
    long.expect_reply(b":2\r\n");
    straying.expect_reply(b"+OK\r\n+QUEUED\r\n*1\r\n$1\r\n3\r\n");
    whole.expect_reply(b"+OK\r\n+QUEUED\r\n+QUEUED\r\n*2\r\n*0\r\n");
    let count = whole.receive_exactly(4);
    assert!(count == b":0\r\n" || count == b":2\r\n", "{count:?}");
}

#[test]
fn a_script_in_a_transaction_changes_the_database() {
    let server = start_server();
    let connection = &mut server.connect("a client: ");
    let elsewhere = "redis.call('SELECT', 7) redis.call('INCR', KEYS[1]) \
        redis.call('SWAPDB', 7, 8) redis.call('SELECT', 8) return redis.call('GET', KEYS[1])";
    let count = eval("return redis.call('INCR', KEYS[1])", &["n"], &[]);
    let replies = "$1\r\n1\r\n:1\r\n";
    expect_all(connection, &[eval(elsewhere, &["n"], &[]), count], replies);
    run(connection, "FLUSHALL", OK);
    run(connection, "DBSIZE", b":0\r\n");
}

fn write_all(connection: &mut Connection, number: usize, has_databases: bool) {
    let names = ["{t}a", "{t}b", "{t}c"];
    let first = names[number % 3];
    let others = [names[(number + 1) % 3], names[(number + 2) % 3]];
    let add = "local key = KEYS[1] redis.call('INCR', key) for _, other in ipairs(ARGV) do \
        redis.call('INCR', other) end return 1";
    let built = "redis.call('INCR', KEYS[1] .. ':meta') return 1";
    for _ in 0..ROUNDS {
        let requests = [
            eval(add, &[first], &others),
            eval(built, &[first], &[]),
            words("FCALL", "add_to", &[first], &[]),
        ];
        expect_all(connection, &requests, ":1\r\n:1\r\n:1\r\n");
        if has_databases {
            run(connection, "SWAPDB 3 4", OK);
        }
    }
}

fn read_all(connection: &mut Connection, is_ended: &AtomicBool) {
    let same = "local all = redis.call('MGET', '{t}a', '{t}b', '{t}c') \
        return all[1] == all[2] and all[2] == all[3] and 1 or 0";
    while !is_ended.load(Relaxed) {
        exchange(connection, &eval(same, &["{t}a"], &[]), b":1\r\n");
        let requests = [
            request(&[b"TOUCH", b"{t}a", b"{t}b"]),
            eval(same, &["{t}b"], &[]),
        ];
        connection.send(&transaction(&requests));
        connection.expect_reply(b"+OK\r\n+QUEUED\r\n+QUEUED\r\n*2\r\n");
        connection.receive_exactly(4);
        connection.expect_reply(b":1\r\n");
    }
}

fn add_up(connect: impl Fn(&str) -> Connection + Sync, has_databases: bool) {
    let library = "#!lua name=adds\nredis.register_function('add_to', function(keys) \
        redis.call('INCR', keys[1] .. ':calls') return 1 end)";
    let connection = &mut connect("first: ");
    exchange(
        connection,
        &request(&[b"FUNCTION", b"LOAD", library.as_bytes()]),
        b"$4\r\nadds\r\n",
    );
    let is_ended = Arc::new(AtomicBool::new(false));
    scope(|scope| {
        let connect = &connect;
        let reads = is_ended.clone();
        scope.spawn(move || read_all(&mut connect("a reader: "), &reads));
        let writers: Vec<_> = (0..CLIENTS)
            .map(|number| {
                scope.spawn(move || write_all(&mut connect("a writer: "), number, has_databases))
            })
            .collect();
        let results: Vec<_> = writers.into_iter().map(|writer| writer.join()).collect();
        is_ended.store(true, Relaxed);
        assert!(results.iter().all(Result::is_ok));
    });
    let all = (CLIENTS * ROUNDS).to_string();
    let third = (CLIENTS * ROUNDS / 3).to_string();
    for name in ["{t}a", "{t}b", "{t}c"] {
        for (end, count) in [("", &all), (":meta", &third), (":calls", &third)] {
            let reply = format!("${}\r\n{count}\r\n", count.len());
            get(
                connection,
                format!("{name}{end}").as_bytes(),
                reply.as_bytes(),
            );
        }
    }
}

#[test]
fn transactions_with_undeclared_keys_add_up() {
    let server = start_server();
    add_up(|name| server.connect(name), true);
}

#[test]
fn transactions_with_undeclared_keys_add_up_in_a_cluster() {
    let servers = start_cluster(1);
    add_up(|name| servers[0].connect(name), false);
}

#[test]
fn a_scan_of_a_cluster_and_scripts_in_transactions_all_end() {
    let servers = start_cluster(1);
    let add = "for _, key in ipairs({KEYS[1], ARGV[1]}) do redis.call('INCR', key) end return 1";

    let mut scan = servers[0].connect("a scan: ");
    let mut script = servers[0].connect("a script: ");
    run(&mut scan, "SET {t}n 0", OK);
    let scans = [request(&[b"CLUSTERSCAN", b"0", b"MATCH", b"none"])];
    for _ in 0..5 {
        scan.send(&transaction(&scans));
        script.send(&transaction(&[eval(add, &["{t}n"], &["{06S}n"])]));
        script.expect_reply(b"+OK\r\n+QUEUED\r\n*1\r\n");
        while script.receive_exactly(1) != b"\n" {}
        scan.expect_reply(b"+OK\r\n+QUEUED\r\n*1\r\n*2\r\n");
        for _ in 0..2 {
            while scan.receive_exactly(1) != b"\n" {}
        }
        while scan.receive_exactly(1) != b"\n" {}
    }
}
