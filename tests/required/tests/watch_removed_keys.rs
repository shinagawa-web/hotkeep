use support::{Connection, OK, OwnServer, run, start_server};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const REFUSED: &[u8] = b"*-1\r\n";
const PONG: &[u8] = b"*1\r\n+PONG\r\n";
const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";

fn start_watching(key: &str) -> (OwnServer, Connection, Connection) {
    let server = start_server();
    let mut watcher = server.connect("watcher: ");
    let other = server.connect("other: ");
    run(&mut watcher, "SET ending value EX 5000", OK);
    run(&mut watcher, "SET lasting value", OK);
    run(&mut watcher, &format!("WATCH {key}"), OK);
    (server, watcher, other)
}

fn remove_keys_that_end(connection: &mut Connection) {
    run(connection, "CONFIG SET maxmemory-policy volatile-ttl", OK);
    run(connection, "CONFIG SET maxmemory 1", OK);
    run(connection, "PING", b"+PONG\r\n");
    run(connection, "EXISTS ending", ZERO);
    run(connection, "EXISTS lasting", ONE);
    run(connection, "CONFIG SET maxmemory 0", OK);
}

fn transaction(connection: &mut Connection, reply: &[u8]) {
    run(connection, "MULTI", OK);
    run(connection, "PING", QUEUED);
    run(connection, "EXEC", reply);
}

#[test]
fn a_key_removed_at_the_memory_limit_counts_as_changed() {
    let (_server, mut watcher, mut other) = start_watching("ending");
    remove_keys_that_end(&mut other);
    transaction(&mut watcher, REFUSED);
    transaction(&mut watcher, PONG);
}

#[test]
fn a_key_that_stays_at_the_memory_limit_is_unchanged() {
    let (_server, mut watcher, mut other) = start_watching("lasting");
    remove_keys_that_end(&mut other);
    transaction(&mut watcher, PONG);
}
