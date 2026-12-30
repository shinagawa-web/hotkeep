use support::{
    Connection, MISSING, OK, OwnServer, bulk, exchange, get, request, run, start_server,
};

const OUT_OF_MEMORY: &[u8] = b"-OOM command not allowed when used memory > 'maxmemory'.\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const ABORTED_BY_LIMIT: &[u8] = b"-EXECABORT Transaction discarded because of: \
OOM command not allowed when used memory > 'maxmemory'.\r\n";
const ONE: &[u8] = b":1\r\n";
const NONE: &[u8] = b":0\r\n";
const WRITE: &str = "redis.call('SET', 'new', 'v') return 1";
const LIBRARY: &str = "#!lua name=library
local function store(keys) return redis.call('SET', keys[1], 'v') end
local function read(keys) return redis.call('GET', keys[1]) end
redis.register_function('store', store)
redis.register_function('read_without_flags', read)
redis.register_function{function_name='store_always', callback=store, flags={'allow-oom'}}
redis.register_function{function_name='read', callback=read, flags={'no-writes'}}";

fn start_filled() -> (OwnServer, Connection) {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "MSET a v b v c v", OK);
    (server, connection)
}

fn reach_limit(connection: &mut Connection) {
    run(connection, "CONFIG SET maxmemory-policy noeviction", OK);
    run(connection, "CONFIG SET maxmemory 1", OK);
}

fn start_full() -> (OwnServer, Connection) {
    let (server, mut connection) = start_filled();
    reach_limit(&mut connection);
    (server, connection)
}

fn expect_unchanged(connection: &mut Connection) {
    run(connection, "DBSIZE", b":3\r\n");
    run(connection, "EXISTS a b c", b":3\r\n");
}

fn eval(script: &str) -> Vec<u8> {
    request(&[b"EVAL", script.as_bytes(), b"0"])
}

fn load(connection: &mut Connection, reply: &[u8]) {
    let line = request(&[b"FUNCTION", b"LOAD", LIBRARY.as_bytes()]);
    exchange(connection, &line, reply);
}

fn expect_out_of_memory(connection: &mut Connection) {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let line = String::from_utf8(line).unwrap();
    assert!(
        line.starts_with("-OOM command not allowed when used memory > 'maxmemory'."),
        "expected the error OOM, received {line:?}"
    );
}

#[test]
fn refused_while_queueing() {
    let (_server, mut connection) = start_full();
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "DEL a", QUEUED);
    run(&mut connection, "SET new v", OUT_OF_MEMORY);
    run(&mut connection, "GET a", QUEUED);
    run(&mut connection, "EXEC", ABORTED);
    expect_unchanged(&mut connection);
    run(&mut connection, "EXEC", b"-ERR EXEC without MULTI\r\n");
}

#[test]
fn refused_then_discarded() {
    let (_server, mut connection) = start_full();
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "SET new v", OUT_OF_MEMORY);
    run(&mut connection, "DISCARD", OK);
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "GET a", QUEUED);
    run(&mut connection, "DEL a", QUEUED);
    run(&mut connection, "EXEC", b"*2\r\n$1\r\nv\r\n:1\r\n");
    run(&mut connection, "DBSIZE", b":2\r\n");
}

#[test]
fn limit_reached_after_queueing() {
    let (server, mut connection) = start_filled();
    let mut other = server.connect("other: ");
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "DEL a", QUEUED);
    run(&mut connection, "SET new v", QUEUED);
    reach_limit(&mut other);
    run(&mut connection, "EXEC", ABORTED_BY_LIMIT);
    expect_unchanged(&mut connection);
    run(&mut connection, "EXEC", b"-ERR EXEC without MULTI\r\n");
}

#[test]
fn limit_reached_after_queueing_without_writes() {
    let (server, mut connection) = start_filled();
    let mut other = server.connect("other: ");
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "GET a", QUEUED);
    run(&mut connection, "DEL a", QUEUED);
    reach_limit(&mut other);
    run(&mut connection, "EXEC", b"*2\r\n$1\r\nv\r\n:1\r\n");
    run(&mut connection, "EXISTS b c", b":2\r\n");
}

#[test]
fn limit_changed_inside_a_transaction() {
    let (_server, mut connection) = start_full();
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "CONFIG SET maxmemory 0", QUEUED);
    run(&mut connection, "SET new v", OUT_OF_MEMORY);
    run(&mut connection, "EXEC", ABORTED);
    run(&mut connection, "SET new v", OUT_OF_MEMORY);
    run(&mut connection, "CONFIG SET maxmemory 0", OK);
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "CONFIG SET maxmemory 1", QUEUED);
    run(&mut connection, "SET new v", QUEUED);
    run(&mut connection, "GET a", QUEUED);
    run(&mut connection, "EXEC", b"*3\r\n+OK\r\n+OK\r\n$1\r\nv\r\n");
    run(&mut connection, "SET newer v", OUT_OF_MEMORY);
    get(&mut connection, b"new", &bulk(b"v"));
}

#[test]
fn scripts_in_transactions() {
    let (_server, mut connection) = start_full();
    run(&mut connection, "MULTI", OK);
    exchange(&mut connection, &eval("return 1"), QUEUED);
    exchange(&mut connection, &eval(WRITE), QUEUED);
    connection.send(&request(&[b"EXEC"]));
    connection.expect_reply(b"*2\r\n:1\r\n");
    expect_out_of_memory(&mut connection);
    run(&mut connection, "MULTI", OK);
    exchange(&mut connection, &eval("#!lua\nreturn 1"), OUT_OF_MEMORY);
    run(&mut connection, "EXEC", ABORTED);
    expect_unchanged(&mut connection);
}

#[test]
fn scripts_without_a_first_line() {
    let (_server, mut connection) = start_full();
    exchange(&mut connection, &eval("return 1"), ONE);
    let read = eval("return redis.call('GET', 'a')");
    exchange(&mut connection, &read, &bulk(b"v"));
    connection.send(&eval(WRITE));
    expect_out_of_memory(&mut connection);
    connection.send(&eval(&format!("redis.call('GET', 'a') {WRITE}")));
    expect_out_of_memory(&mut connection);
    let caught = eval("return redis.pcall('SET', 'new', 'v').err");
    let error = b"OOM command not allowed when used memory > 'maxmemory'.";
    exchange(&mut connection, &caught, &bulk(error));
    expect_unchanged(&mut connection);
    let del = eval("return redis.call('DEL', 'a')");
    exchange(&mut connection, &del, ONE);
    run(&mut connection, "EXISTS a b c", b":2\r\n");
}

#[test]
fn script_writes_after_it_removed_something() {
    let (_server, mut connection) = start_full();
    let script = eval(&format!("redis.call('DEL', 'a') {WRITE}"));
    exchange(&mut connection, &script, ONE);
    get(&mut connection, b"a", MISSING);
    get(&mut connection, b"new", &bulk(b"v"));
    run(&mut connection, "EXISTS b c", b":2\r\n");
}

#[test]
fn scripts_with_a_first_line() {
    let (_server, mut connection) = start_full();
    for start in ["#!lua", "#!lua flags=allow-stale"] {
        println!("{start}");
        let script = eval(&format!("{start}\nreturn 1"));
        exchange(&mut connection, &script, OUT_OF_MEMORY);
        let script = eval(&format!("{start}\n{WRITE}"));
        exchange(&mut connection, &script, OUT_OF_MEMORY);
    }
    expect_unchanged(&mut connection);
}

#[test]
fn scripts_with_no_writes() {
    let (_server, mut connection) = start_full();
    let read = eval("#!lua flags=no-writes\nreturn redis.call('GET', 'a')");
    exchange(&mut connection, &read, &bulk(b"v"));
    connection.send(&eval(&format!("#!lua flags=no-writes\n{WRITE}")));
    expect_out_of_memory(&mut connection);
    let read = b"return redis.call('GET', 'a')";
    let read = request(&[b"EVAL_RO", read, b"0"]);
    exchange(&mut connection, &read, &bulk(b"v"));
    let read = request(&[b"EVAL_RO", b"#!lua\nreturn 1", b"0"]);
    exchange(&mut connection, &read, OUT_OF_MEMORY);
    expect_unchanged(&mut connection);
}

#[test]
fn scripts_with_allow_oom() {
    let (_server, mut connection) = start_full();
    let script = eval(&format!("#!lua flags=allow-oom\n{WRITE}"));
    exchange(&mut connection, &script, ONE);
    get(&mut connection, b"new", &bulk(b"v"));
    run(&mut connection, "DBSIZE", b":4\r\n");
    run(&mut connection, "SET newer v", OUT_OF_MEMORY);
}

#[test]
fn script_load() {
    let (_server, mut connection) = start_full();
    let line = request(&[b"SCRIPT", b"LOAD", b"return 1"]);
    exchange(&mut connection, &line, OUT_OF_MEMORY);
    let hash = "e0e1f9fabfc9d4800c877a703b823ac0578ff8db";
    let exists = format!("SCRIPT EXISTS {hash}");
    run(&mut connection, &exists, b"*1\r\n:0\r\n");
    run(&mut connection, "CONFIG SET maxmemory 0", OK);
    exchange(&mut connection, &line, &bulk(hash.as_bytes()));
    run(&mut connection, "CONFIG SET maxmemory 1", OK);
    run(&mut connection, &format!("EVALSHA {hash} 0"), ONE);
    run(&mut connection, "SCRIPT FLUSH", OK);
    run(&mut connection, &exists, b"*1\r\n:0\r\n");
}

#[test]
fn function_load() {
    let (_server, mut connection) = start_full();
    load(&mut connection, OUT_OF_MEMORY);
    run(&mut connection, "FUNCTION RESTORE payload", OUT_OF_MEMORY);
    run(&mut connection, "FUNCTION LIST", b"*0\r\n");
    run(&mut connection, "CONFIG SET maxmemory 0", OK);
    load(&mut connection, &bulk(b"library"));
    run(&mut connection, "CONFIG SET maxmemory 1", OK);
    load(&mut connection, OUT_OF_MEMORY);
    run(&mut connection, "FUNCTION DELETE library", OK);
    run(&mut connection, "FUNCTION FLUSH", OK);
    expect_unchanged(&mut connection);
}

#[test]
fn function_calls() {
    let (_server, mut connection) = start_filled();
    load(&mut connection, &bulk(b"library"));
    reach_limit(&mut connection);
    run(&mut connection, "FCALL store 1 new", OUT_OF_MEMORY);
    let line = "FCALL read_without_flags 1 a";
    run(&mut connection, line, OUT_OF_MEMORY);
    run(&mut connection, "EXISTS new", NONE);
    run(&mut connection, "FCALL read 1 a", &bulk(b"v"));
    run(&mut connection, "FCALL_RO read 1 a", &bulk(b"v"));
    expect_unchanged(&mut connection);
    run(&mut connection, "FCALL store_always 1 new", OK);
    get(&mut connection, b"new", &bulk(b"v"));
    run(&mut connection, "DBSIZE", b":4\r\n");
}
