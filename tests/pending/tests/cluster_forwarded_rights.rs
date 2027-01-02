use support::{Connection, OK, OwnServer, bulk, exchange, request, run, start_cluster};

// With two servers, the first has the slot of {bar}, the second has that of {foo}.
const FOO: usize = 12182;
const LIBRARY: &[u8] = b"#!lua name=library\nredis.register_function('act', function(keys) \
    return redis.call('GET', '{foo}secret') end)";
const SCRIPT: &[u8] = b"return redis.call('GET','{foo}secret')";

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let end = b"the end of the reply";
    let echo = bulk(end);
    connection.send(&[request(&words), request(&[b"ECHO", end])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(&echo) {
        reply.extend(connection.receive_exactly(1));
    }
    String::from_utf8(reply).unwrap()
}

/// Two servers of which the first passes requests on, and a user alice there who may use only the
/// key {foo}a. There are none when Valkey runs, which cannot pass requests on.
fn start() -> Option<(Vec<OwnServer>, Connection, Connection)> {
    let servers = start_cluster(2);
    let [mut first, mut second] = [0, 1].map(|number| servers[number].connect("server: "));
    if ask(&mut first, "INFO server").contains("server_name:valkey") {
        return None;
    }
    run(&mut first, "CONFIG SET cluster-forward-requests yes", OK);
    for connection in [&mut first, &mut second] {
        let load = request(&[b"FUNCTION", b"LOAD", LIBRARY]);
        exchange(connection, &load, &bulk(b"library"));
    }
    run(&mut first, "SET {foo}secret hidden", OK);
    run(&mut first, "RPUSH {foo}a 1", b":1\r\n");
    run(&mut first, "ACL SETUSER alice on nopass ~{foo}a +@all", OK);
    let mut alice = servers[0].connect("alice: ");
    run(&mut alice, "AUTH alice any", OK);
    Some((servers, first, alice))
}

fn requests() -> [Vec<u8>; 4] {
    [
        request(&[b"EVAL", SCRIPT, b"1", b"{foo}a"]),
        request(&[b"EVAL_RO", SCRIPT, b"1", b"{foo}a"]),
        request(&[b"FCALL", b"act", b"1", b"{foo}a"]),
        request(&[b"SORT", b"{foo}a", b"BY", b"nosort", b"GET", b"{foo}secret"]),
    ]
}

#[test]
fn a_limited_user_gets_no_more_rights_on_the_other_server() {
    let Some((servers, _first, mut alice)) = start() else {
        return;
    };
    let moved = format!("-MOVED {FOO} 127.0.0.1:{}\r\n", servers[1].port());
    for request in requests() {
        exchange(&mut alice, &request, moved.as_bytes());
    }
    run(&mut alice, "EVALSHA 0123 1 {foo}a", moved.as_bytes());
    run(&mut alice, "LLEN {foo}a", b":1\r\n");
}

#[test]
fn scripts_of_a_user_with_all_rights_are_passed_on() {
    let Some((_servers, mut first, _alice)) = start() else {
        return;
    };
    for request in &requests()[..3] {
        exchange(&mut first, request, &bulk(b"hidden"));
    }
    run(&mut first, "SORT {foo}a", b"*1\r\n$1\r\n1\r\n");
}
