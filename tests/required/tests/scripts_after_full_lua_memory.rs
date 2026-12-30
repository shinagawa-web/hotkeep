use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, bulk, exchange, request, start_server};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const ONE: &[u8] = b":1\r\n";
const TWO: &[u8] = b":2\r\n";
const RETURN_TWO: &str = "return 2";
const RETURN_TWO_HASH: &str = "7f923f79fe76194c868d7e1d0820de36700eb649";
const FILL: &str = "local last local zeros = {} for i = 1, 100 do zeros[i] = 0 end
pcall(function() for i = 1, 200000 do last = { last, unpack(zeros) } end end)
for i = 1, 100000 do last = { last } end return 1";
const FILL_AND_CATCH: &str = "pcall(function()
    local last local zeros = {} for i = 1, 100 do zeros[i] = 0 end
    pcall(function() for i = 1, 200000 do last = { last, unpack(zeros) } end end)
    for i = 1, 100000 do last = { last } end
end) return 1";
const LIBRARY: &str = "#!lua name=lib
server.register_function('two', function() return 2 end)";
const KEEPING_LIBRARY: &str = "#!lua name=keeping
local last
local zeros = {}
for i = 1, 100 do zeros[i] = 0 end
server.register_function('keep', function()
    pcall(function() for i = 1, 200000 do last = { last, unpack(zeros) } end end)
    for i = 1, 100000 do last = { last } end
    return 1
end)";

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn start_alone() -> (OwnServer, MutexGuard<'static, ()>) {
    let turn = ONE_AT_A_TIME.lock();
    let turn = turn.unwrap_or_else(PoisonError::into_inner);
    (start_server(), turn)
}

fn eval(script: &str) -> Vec<u8> {
    request(&[b"EVAL", script.as_bytes(), b"0"])
}

fn load_library(connection: &mut Connection, text: &str, name: &str) {
    let load = request(&[b"FUNCTION", b"LOAD", text.as_bytes()]);
    exchange(connection, &load, &bulk(name.as_bytes()));
}

fn after_first_line(received: &[u8]) -> &[u8] {
    let end = received.windows(2).position(|pair| pair == b"\r\n");
    end.map_or(&[], |end| &received[end + 2..])
}

fn expect_after(connection: &mut Connection, fill: &[u8], next: &[(Vec<u8>, &[u8])]) {
    let requests = next.iter().flat_map(|(request, _)| request);
    let requests: Vec<_> = fill.iter().chain(requests).copied().collect();
    connection.send(&requests);
    let expected: Vec<_> = next.iter().flat_map(|(_, reply)| *reply).copied().collect();
    let deadline = Instant::now() + LONGEST_WAIT;
    let mut received = Vec::new();
    while after_first_line(&received).len() < expected.len() && Instant::now() < deadline {
        received.extend(connection.receive_for(PAUSE).0);
    }
    assert_eq!(
        after_first_line(&received).escape_ascii().to_string(),
        expected.escape_ascii().to_string()
    );
}

#[test]
fn new_scripts_run_after_a_script_that_fills_the_memory() {
    let (server, _turn) = start_alone();
    let mut connection = server.connect("");
    let argument = request(&[b"EVAL", b"return ARGV[1]", b"0", b"text"]);
    let next = [(eval(RETURN_TWO), TWO), (argument, b"$4\r\ntext\r\n")];
    expect_after(&mut connection, &eval(FILL), &next);
}

#[test]
fn new_scripts_run_after_a_script_that_catches_the_error() {
    let (server, _turn) = start_alone();
    let mut connection = server.connect("");
    let next = [(eval(RETURN_TWO), TWO), (eval("return 1"), ONE)];
    expect_after(&mut connection, &eval(FILL_AND_CATCH), &next);
}

#[test]
fn a_loaded_script_runs_after_a_script_that_fills_the_memory() {
    let (server, _turn) = start_alone();
    let mut connection = server.connect("");
    let load = request(&[b"SCRIPT", b"LOAD", RETURN_TWO.as_bytes()]);
    let hash = bulk(RETURN_TWO_HASH.as_bytes());
    exchange(&mut connection, &load, &hash);
    let call = request(&[b"EVALSHA", RETURN_TWO_HASH.as_bytes(), b"0"]);
    let next = [(call.clone(), TWO), (load, &*hash), (call, TWO)];
    expect_after(&mut connection, &eval(FILL), &next);
}

#[test]
fn a_function_runs_after_a_script_that_fills_the_memory() {
    let (server, _turn) = start_alone();
    let mut connection = server.connect("");
    load_library(&mut connection, LIBRARY, "lib");
    let call = request(&[b"FCALL", b"two", b"0"]);
    exchange(&mut connection, &call, TWO);
    let next = [(call.clone(), TWO), (call, TWO)];
    expect_after(&mut connection, &eval(FILL), &next);
}

#[test]
fn a_library_loads_after_a_script_that_fills_the_memory() {
    let (server, _turn) = start_alone();
    let mut connection = server.connect("");
    let load = request(&[b"FUNCTION", b"LOAD", LIBRARY.as_bytes()]);
    let call = request(&[b"FCALL", b"two", b"0"]);
    let next = [(load, &*bulk(b"lib")), (call, TWO)];
    expect_after(&mut connection, &eval(FILL), &next);
}

#[test]
fn scripts_and_functions_run_after_a_function_that_keeps_much_memory() {
    let (server, _turn) = start_alone();
    let mut connection = server.connect("");
    load_library(&mut connection, KEEPING_LIBRARY, "keeping");
    load_library(&mut connection, LIBRARY, "lib");
    let fill = request(&[b"FCALL", b"keep", b"0"]);
    let call = request(&[b"FCALL", b"two", b"0"]);
    let next = [(eval(RETURN_TWO), TWO), (call, TWO)];
    expect_after(&mut connection, &fill, &next);
}
