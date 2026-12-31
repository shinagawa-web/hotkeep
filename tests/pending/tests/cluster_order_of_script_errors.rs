use support::{Connection, OK, OwnServer, exchange, request, run, start_cluster};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const TRY_AGAIN: &[u8] = b"-TRYAGAIN Multiple keys request during rehashing of slot\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const NOT_LOCAL: &[u8] = b"-ERR Attempted to access a non local key in a cluster node\r\n";
const FULL: &[u8] = b"-OOM command not allowed when used memory > 'maxmemory'.\r\n";
const ONLY_READS: &[u8] = b"-ERR Write commands are not allowed from read-only scripts.\r\n";
const WRONG_NUMBER: &[u8] = b"-ERR Wrong number of args calling command from script\r\n";
const UNKNOWN: &[u8] = b"-ERR Unknown command called from script\r\n";

fn start(slot: &str, action: &str) -> [OwnServer; 2] {
    let servers: [OwnServer; 2] = start_cluster(2).try_into().ok().unwrap();
    let mut other = servers[1].connect("other: ");
    other.send(&request(&[b"CLUSTER", b"MYID"]));
    let id = other.receive_exactly(47);
    let id = str::from_utf8(&id[5..45]).unwrap();
    let mut connection = servers[0].connect("start: ");
    let line = format!("CLUSTER SETSLOT {slot} {action} {id}");
    run(&mut connection, &line, OK);
    servers
}

fn call(connection: &mut Connection, command: &str, call: &str, reply: &[u8]) {
    println!("{command} {call}");
    let script = format!("return redis.pcall({call})");
    let words = [command.as_bytes(), script.as_bytes(), b"0"];
    exchange(connection, &request(&words), reply);
}

#[test]
fn a_move_in_an_open_slot_is_refused_before_a_write() {
    let servers = start("12182", "IMPORTING");
    let mut connection = servers[0].connect("coming: ");
    run(&mut connection, "MOVE {foo}1 1", TRY_AGAIN);
    run(&mut connection, "ASKING", OK);
    run(&mut connection, "MOVE {foo}1 1", TRY_AGAIN);
    run(&mut connection, "ASKING", OK);
    call(&mut connection, "EVAL_RO", "'move', '{foo}1', 1", NOT_LOCAL);
    run(&mut connection, "ASKING", OK);
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "PING", QUEUED);
    run(&mut connection, "MOVE {foo}1 1", TRY_AGAIN);
    run(&mut connection, "EXEC", ABORTED);
}

#[test]
fn a_full_memory_comes_before_the_slot_and_the_slot_before_a_write() {
    let servers = start_cluster(2);
    let mut connection = servers[0].connect("");
    let flags = "#!lua flags=no-writes\n";
    let script = |calls: &str| format!("{flags}redis.call('get', '{{b}}1') {calls}");
    let publish = script("return redis.pcall('pfcount', '{c}1')");
    let words = request(&[b"EVAL", publish.as_bytes(), b"0"]);
    exchange(&mut connection, &words, ONLY_READS);
    for (line, reply) in [
        ("'nosuch', '{foo}1'", UNKNOWN),
        ("'set', '{foo}1'", WRONG_NUMBER),
        ("'set', '{foo}1', 'value'", NOT_LOCAL),
        ("'set', '{b}1', 'value'", ONLY_READS),
    ] {
        call(&mut connection, "EVAL_RO", line, reply);
    }
    run(
        &mut connection,
        "CONFIG SET maxmemory-policy noeviction",
        OK,
    );
    run(&mut connection, "CONFIG SET maxmemory 1", OK);
    for (line, reply) in [
        ("'set', '{foo}1'", WRONG_NUMBER),
        ("'set', '{foo}1', 'value'", FULL),
        ("'set', '{b}1', 'value'", FULL),
        ("'del', '{foo}1'", NOT_LOCAL),
        ("'del', '{b}1'", ONLY_READS),
    ] {
        call(&mut connection, "EVAL_RO", line, reply);
    }
}
