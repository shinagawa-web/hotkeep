use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, exchange, request, run, start_server};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PONG: &str = "+PONG\r\n";
const TIMED_OUT: &str = "-ERR Error registering functions: ERR FUNCTION LOAD timeout\r\n";
const SPINNERS: &str = "local function spin() while true do end end \
    local function mid() while true do coroutine.resume(coroutine.create(spin)) end end ";
const NESTED: &str = "while true do coroutine.resume(coroutine.create(mid)) end";
const KEPT: &str = "#!lua name=kept\nserver.register_function('kept', function() return 1 end)";
const HARMLESS: &str = "#!lua name=lib\nserver.register_function('f', function() end)";

type Sum = fn(&[u8]) -> [u8; 8];

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap()
}

fn expect_start(connection: &mut Connection, start: &str) {
    let line = receive_line(connection);
    assert!(
        line.starts_with(start),
        "expected {start:?}, received {line:?}"
    );
}

fn wait_for_ping(connection: &mut Connection, start: &str) {
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        connection.send(&request(&[b"PING"]));
        let line = receive_line(connection);
        if line.starts_with(start) {
            return;
        }
        assert!(Instant::now() < deadline, "PING still gives {line:?}");
        sleep(Duration::from_millis(10));
    }
}

fn start_with_low_threshold() -> OwnServer {
    let server = start_server();
    let line = "CONFIG SET busy-reply-threshold 50";
    run(&mut server.connect("setup: "), line, OK);
    server
}

fn expect_end_after_kill(server: &OwnServer, call: &[&[u8]], kill: &str) {
    let mut runner = server.connect("runner: ");
    let mut other = server.connect("other: ");
    runner.send(&request(call));
    wait_for_ping(&mut other, "-BUSY ");
    run(&mut other, kill, OK);
    wait_for_ping(&mut other, PONG);
    expect_start(
        &mut runner,
        &format!("-ERR Script killed by user with {kill}."),
    );
    exchange(&mut runner, &request(&[b"PING"]), PONG.as_bytes());
}

fn expect_script_to_end(body: &str) {
    let server = start_with_low_threshold();
    let script = format!("{SPINNERS}{body}");
    expect_end_after_kill(&server, &[b"EVAL", script.as_bytes(), b"0"], "SCRIPT KILL");
}

fn expect_function_to_end(body: &str) {
    let server = start_with_low_threshold();
    let register = format!("server.register_function('f', function() {body} end)");
    let library = format!("#!lua name=lib\n{SPINNERS}{register}");
    let mut setup = server.connect("setup: ");
    load(&mut setup, &library);
    setup.expect_reply(&bulk(b"lib"));
    expect_end_after_kill(&server, &[b"FCALL", b"f", b"0"], "FUNCTION KILL");
}

fn load(connection: &mut Connection, library: &str) {
    connection.send(&request(&[b"FUNCTION", b"LOAD", library.as_bytes()]));
}

fn expect_only_kept(server: &OwnServer) {
    let mut other = server.connect("other: ");
    run(&mut other, "FCALL kept 0", b":1\r\n");
    run(&mut other, "FCALL f 0", b"-ERR Function not found\r\n");
    other.send(&request(&[b"FUNCTION", b"LIST"]));
    expect_start(&mut other, "*1\r\n");
}

fn start_with_a_library() -> OwnServer {
    let server = start_server();
    let mut setup = server.connect("setup: ");
    load(&mut setup, KEPT);
    setup.expect_reply(&bulk(b"kept"));
    server
}

fn check_loads(cases: &[(&str, &str)]) {
    let server = start_with_a_library();
    let mut loader = server.connect("loader: ");
    for (body, start) in cases {
        println!("{body}");
        load(&mut loader, &format!("#!lua name=lib\n{body}"));
        expect_start(&mut loader, start);
        expect_only_kept(&server);
    }
}

fn dump(server: &OwnServer) -> Vec<u8> {
    let mut connection = server.connect("dump: ");
    connection.send(&request(&[b"FUNCTION", b"DUMP"]));
    let line = receive_line(&mut connection);
    let length: usize = line[1..].trim().parse().unwrap();
    let mut dump = connection.receive_exactly(length + 2);
    dump.truncate(length);
    dump
}

fn sum_of_valkey(bytes: &[u8]) -> [u8; 8] {
    let mut sum = 0u64;
    for byte in bytes {
        sum ^= u64::from(*byte);
        for _ in 0..8 {
            sum = (sum >> 1) ^ ((sum & 1) * 0x95ac_9329_ac4b_c9b5);
        }
    }
    sum.to_le_bytes()
}

fn sum_of_hotkeep(bytes: &[u8]) -> [u8; 8] {
    let (words, rest) = bytes.as_chunks();
    let words = words.iter().map(|word| u64::from_le_bytes(*word));
    let numbers = words.chain(rest.iter().map(|byte| u64::from(*byte)));
    let sum = numbers.fold(0xcbf29ce484222325, |sum: u64, number| {
        (sum.rotate_left(29) ^ number).wrapping_mul(0x9e3779b97f4a7c15)
    });
    sum.to_le_bytes()
}

fn dump_with_a_loop() -> Vec<u8> {
    let server = start_server();
    let mut setup = server.connect("setup: ");
    load(&mut setup, HARMLESS);
    setup.expect_reply(&bulk(b"lib"));
    let mut dump = dump(&server);
    let end = dump.len() - 8;
    let sums: [Sum; 2] = [sum_of_valkey, sum_of_hotkeep];
    let sum = sums.iter().find(|sum| dump[end..] == sum(&dump[..end]));
    let sum = sum.expect("the dump ends with a known sum");
    let length = HARMLESS.len();
    let place = dump
        .windows(length)
        .position(|part| part == HARMLESS.as_bytes());
    let place = place.expect("the dump holds the library as it is");
    let stuck = format!("{:length$}", "#!lua name=lib\nwhile true do end");
    dump[place..place + length].copy_from_slice(stuck.as_bytes());
    let sum = sum(&dump[..end]);
    dump[end..].copy_from_slice(&sum);
    dump
}

#[test]
fn a_script_with_nested_coroutines_is_killed() {
    expect_script_to_end(NESTED);
}

#[test]
fn a_script_that_catches_errors_is_killed() {
    expect_script_to_end(&format!("while true do pcall(function() {NESTED} end) end"));
}

#[test]
fn a_function_with_nested_coroutines_is_killed() {
    expect_function_to_end(NESTED);
}

#[test]
fn a_function_that_catches_errors_is_killed() {
    expect_function_to_end(&format!("while true do pcall(function() {NESTED} end) end"));
}

#[test]
fn a_library_that_does_not_end_is_refused() {
    check_loads(&[
        ("while true do end", TIMED_OUT),
        (
            "server.register_function('f', function() return 1 end) while true do end",
            TIMED_OUT,
        ),
    ]);
}

#[test]
fn a_library_that_hides_its_loop_is_refused() {
    let refused = "-ERR Error registering functions: ERR ";
    let nested = format!("{SPINNERS}{NESTED}");
    check_loads(&[
        (&nested, refused),
        (
            "while true do pcall(function() while true do end end) end",
            refused,
        ),
    ]);
}

#[test]
fn a_restored_library_that_does_not_end_is_refused() {
    let dump = dump_with_a_loop();
    let server = start_with_a_library();
    let mut loader = server.connect("loader: ");
    for policy in ["APPEND", "REPLACE", "FLUSH"] {
        println!("{policy}");
        let words: [&[u8]; 4] = [b"FUNCTION", b"RESTORE", &dump, policy.as_bytes()];
        exchange(&mut loader, &request(&words), TIMED_OUT.as_bytes());
        expect_only_kept(&server);
    }
}
