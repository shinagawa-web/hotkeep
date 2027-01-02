use support::{Connection, OK, OwnServer, exchange, request, run, start_cluster};

const NOT_LOCAL: &[u8] = b"-ERR Attempted to access a non local key in a cluster node\r\n";
const OTHER_SLOT: &[u8] =
    b"-ERR Script attempted to access keys that do not hash to the same slot\r\n";
const VALUE: &[u8] = b"$1\r\n1\r\n";
const FLAGS: &str = "#!lua\n";

fn start() -> (Vec<OwnServer>, Connection) {
    let servers = start_cluster(2);
    let mut other = servers[1].connect("other: ");
    other.send(&request(&[b"CLUSTER", b"MYID"]));
    let id = other.receive_exactly(47);
    let id = str::from_utf8(&id[5..45]).unwrap();
    let mut connection = servers[0].connect("giver: ");
    run(&mut connection, "SET k2 1", OK);
    run(&mut connection, "SET {b}1 1", OK);
    let line = format!("CLUSTER SETSLOT 449 MIGRATING {id}");
    run(&mut connection, &line, OK);
    (servers, connection)
}

fn check(connection: &mut Connection, script: &str, keys: &[&str], reply: &[u8]) {
    println!("{script} {keys:?}");
    let count = keys.len().to_string();
    let mut words = vec![&b"EVAL"[..], script.as_bytes(), count.as_bytes()];
    words.extend(keys.iter().map(|key| key.as_bytes()));
    exchange(connection, &request(&words), reply);
}

#[test]
fn a_first_call_with_a_key_of_a_leaving_slot_is_refused() {
    let (_servers, mut connection) = start();
    for (script, reply) in [
        ("return redis.pcall('GET', 'k2')", NOT_LOCAL),
        ("return redis.pcall('SET', 'k2', '2')", NOT_LOCAL),
        ("return redis.pcall('EXISTS', 'k2', 'k2')", NOT_LOCAL),
        ("return redis.pcall('GET', KEYS[1])", VALUE),
    ] {
        check(&mut connection, script, &["{b}1"], reply);
    }
    for keys in [&[][..], &["k2"]] {
        check(
            &mut connection,
            "return redis.pcall('GET', 'k2')",
            keys,
            VALUE,
        );
    }
}

#[test]
fn a_later_call_with_a_key_of_a_leaving_slot_is_run() {
    let (_servers, mut connection) = start();
    for first in [
        "redis.call('GET', KEYS[1])",
        "redis.call('GET', '{b}2')",
        "redis.call('PING')",
        "redis.pcall('GET', 'k2')",
    ] {
        let script = format!("{first} return redis.pcall('GET', 'k2')");
        check(&mut connection, &script, &["{b}1"], VALUE);
    }
}

#[test]
fn a_script_with_flags_is_refused_at_each_call() {
    let (_servers, mut connection) = start();
    for (calls, reply) in [
        ("return redis.pcall('GET', 'k2')", NOT_LOCAL),
        (
            "redis.pcall('GET', 'k2') return redis.pcall('GET', 'k2')",
            NOT_LOCAL,
        ),
        (
            "redis.call('GET', '{b}1') return redis.pcall('GET', 'k2')",
            NOT_LOCAL,
        ),
        (
            "redis.call('PING') return redis.pcall('GET', 'k2')",
            OTHER_SLOT,
        ),
    ] {
        check(
            &mut connection,
            &format!("{FLAGS}{calls}"),
            &["{b}1"],
            reply,
        );
    }
}
