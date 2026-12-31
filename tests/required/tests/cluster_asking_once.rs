use support::{Connection, MISSING, OK, OwnServer, exchange, request, run, start_cluster};

const QUEUED: &[u8] = b"+QUEUED\r\n";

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

const NOT_LOCAL: &[u8] =
    b"-ERR Attempted to access a non local key in a cluster node script: on @user_script:1.\r\n";

fn set_in_script(connection: &mut Connection, reply: &[u8]) {
    let script = b"return redis.call('SET', ARGV[1], 'value')";
    exchange(
        connection,
        &request(&[b"EVAL", script, b"0", b"foo"]),
        reply,
    );
}

#[test]
fn asking_ends_with_exec_and_reset() {
    let servers = start("12182", "IMPORTING");
    let moved = format!("-MOVED 12182 127.0.0.1:{}\r\n", servers[1].port());
    let mut connection = servers[0].connect("asking: ");
    for (line, reply) in [
        ("EXEC", &b"-ERR EXEC without MULTI\r\n"[..]),
        ("RESET", b"+RESET\r\n"),
    ] {
        run(&mut connection, "ASKING", OK);
        run(&mut connection, line, reply);
        run(&mut connection, "GET foo", moved.as_bytes());
    }
    run(&mut connection, "ASKING", OK);
    run(&mut connection, "GET foo", MISSING);
}

#[test]
fn scripts_use_keys_of_a_coming_slot_only_after_asking() {
    let servers = start("12182", "IMPORTING");
    let mut connection = servers[0].connect("scripts: ");
    set_in_script(&mut connection, NOT_LOCAL);
    run(&mut connection, "ASKING", OK);
    set_in_script(&mut connection, OK);
    set_in_script(&mut connection, NOT_LOCAL);
    for (is_asking, reply) in [(true, OK), (false, NOT_LOCAL)] {
        if is_asking {
            run(&mut connection, "ASKING", OK);
        }
        run(&mut connection, "MULTI", OK);
        set_in_script(&mut connection, QUEUED);
        run(&mut connection, "EXEC", &[b"*1\r\n", reply].concat());
    }
    set_in_script(&mut connection, NOT_LOCAL);
}
