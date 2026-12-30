use std::thread::scope;
use support::{Connection, exchange, get, on_connection, request, run, start_server};

const ROUNDS: usize = 200;

fn eval(script: &str, keys: &[&str], values: &[&str]) -> Vec<u8> {
    let count = keys.len().to_string();
    let words = [&["EVAL", script, &count], keys, values].concat();
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    request(&words)
}

fn expect_in_transaction(connection: &mut Connection, script: &[u8], reply: &str) {
    let sent = [request(&[b"MULTI"]), script.into(), request(&[b"EXEC"])].concat();
    let expected = format!("+OK\r\n+QUEUED\r\n*1\r\n{reply}");
    exchange(connection, &sent, expected.as_bytes());
}

fn expect_twice(connection: &mut Connection, script: &str, reply: &str) {
    let script = eval(script, &["named"], &["other"]);
    for _ in 0..2 {
        run(connection, "MSET named 1 other 2", b"+OK\r\n");
        expect_in_transaction(connection, &script, reply);
    }
}

#[test]
fn scripts_use_named_and_other_keys_in_transactions() {
    on_connection(|connection| {
        for (script, reply) in [
            ("return redis.call('GET', KEYS[1])", "$1\r\n1\r\n"),
            ("return redis.pcall( \"incr\" , KEYS[1] )", ":2\r\n"),
            ("return redis.call('APPEND', KEYS[1], ARGV[1])", ":6\r\n"),
            ("return redis.status_reply('FINE')", "+FINE\r\n"),
            ("return 7", ":7\r\n"),
            ("return #KEYS", ":1\r\n"),
            ("return redis.call('GET', ARGV[1])", "$1\r\n2\r\n"),
            ("return redis.call('GET', 'other')", "$1\r\n2\r\n"),
            ("return redis.call('DEL', KEYS[1], ARGV[1])", ":2\r\n"),
            ("return redis.call('GET', KEYS[#ARGV])", "$1\r\n1\r\n"),
            ("return redis.call('STRLEN', KEYS[1] .. 'x')", ":0\r\n"),
            (
                "local name = 'GET' return redis.call(name, ARGV[1])",
                "$1\r\n2\r\n",
            ),
            ("return redis.call('DBSIZE') > 1", ":1\r\n"),
            ("return server.call('GET', ARGV[1])", "$1\r\n2\r\n"),
            (
                "return _G['re' .. 'dis'].call('GET', ARGV[1])",
                "$1\r\n2\r\n",
            ),
            ("return redis['call']('GET', ARGV[1])", "$1\r\n2\r\n"),
            (
                "local call = redis.call return call('GET', ARGV[1])",
                "$1\r\n2\r\n",
            ),
            (
                "KEYS[1] = ARGV[1] return redis.call('GET', KEYS[1])",
                "$1\r\n2\r\n",
            ),
            (
                "redis.call('GET', KEYS[1]) KEYS[1] = ARGV[1] return redis.call('GET', KEYS[1])",
                "$1\r\n2\r\n",
            ),
        ] {
            expect_twice(connection, script, reply);
        }
    });
}

#[test]
fn a_script_with_named_keys_uses_the_chosen_database() {
    let server = start_server();
    let connection = &mut server.connect("a client");
    let add = eval("return redis.call('INCR', KEYS[1])", &["key"], &[]);
    expect_in_transaction(connection, &add, ":1\r\n");
    let select = request(&[b"SELECT", b"3"]);
    let sent = [request(&[b"MULTI"]), select, add, request(&[b"EXEC"])].concat();
    let expected = b"+OK\r\n+QUEUED\r\n+QUEUED\r\n*2\r\n+OK\r\n:1\r\n";
    exchange(connection, &sent, expected);
    get(connection, b"key", b"$1\r\n1\r\n");
}

#[test]
fn transactions_with_scripts_in_other_orders_all_end() {
    let server = start_server();
    let add = "return redis.call('INCR', KEYS[1])";
    let add_unnamed = "local key = KEYS[1] return redis.call('INCR', key)";
    scope(|scope| {
        for number in 0..4 {
            let server = &server;
            scope.spawn(move || {
                let connection = &mut server.connect("one of the clients");
                let mut keys = ["first", "second"];
                keys.rotate_left(number % 2);
                let scripts = [add, add_unnamed];
                let parts = [
                    request(&[b"MULTI"]),
                    eval(add, &keys[..1], &[]),
                    eval(scripts[number / 2], &keys[1..], &[]),
                    request(&[b"EXEC"]),
                ];
                for _ in 0..ROUNDS {
                    connection.send(&parts.concat());
                    connection.expect_reply(b"+OK\r\n+QUEUED\r\n+QUEUED\r\n*2\r\n");
                    for _ in 0..2 {
                        while connection.receive_exactly(1) != b"\n" {}
                    }
                }
            });
        }
    });
    let connection = &mut server.connect("the last client");
    let count = (4 * ROUNDS).to_string();
    let expected = format!("*2\r\n${0}\r\n{count}\r\n${0}\r\n{count}\r\n", count.len());
    run(connection, "MGET first second", expected.as_bytes());
}
