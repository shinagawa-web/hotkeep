use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, array, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const ONE: &[u8] = b":1\r\n";
const ZERO: &[u8] = b":0\r\n";
const VALUE: &[u8] = b"$1\r\n1\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NOT_IMPORTING: &[u8] = b"-ERR Server is not in import mode\r\n";
const OUT_OF_MEMORY: &[u8] = b"-OOM command not allowed when used memory > 'maxmemory'.\r\n";

/// The second client is the source of the import.
fn start() -> (OwnServer, Connection, Connection) {
    let server = start_server();
    let mut other = server.connect("other: ");
    let mut source = server.connect("source: ");
    set_mode(&mut other, "yes");
    run(&mut source, "CLIENT IMPORT-SOURCE ON", OK);
    (server, other, source)
}

fn set_mode(connection: &mut Connection, mode: &str) {
    run(connection, &format!("CONFIG SET import-mode {mode}"), OK);
}

fn let_end(connection: &mut Connection, key: &str) {
    run(connection, &format!("SET {key} 1 PX 1"), OK);
    sleep(PAUSE);
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap()
}

fn flags(connection: &mut Connection) -> String {
    connection.send(&request(&[b"CLIENT", b"INFO"]));
    let start = read_line(connection);
    let length: usize = start[1..].trim_end().parse().unwrap();
    let line = String::from_utf8(connection.receive_exactly(length + 2)).unwrap();
    let mut fields = line.split(' ');
    let flags = fields.find_map(|field| field.strip_prefix("flags="));
    flags.expect(&line).into()
}

fn wait_for_size(connection: &mut Connection, wanted: usize) {
    let deadline = Instant::now() + LIMIT;
    let wanted = format!(":{wanted}\r\n");
    loop {
        connection.send(&request(&[b"DBSIZE"]));
        let found = read_line(connection);
        if found == wanted {
            return;
        }
        assert!(Instant::now() < deadline, "{found:?}, not {wanted:?}");
        sleep(PAUSE);
    }
}

#[test]
fn mode_is_shown() {
    let server = start_server();
    let mut connection = server.connect("");
    let error = b"-ERR CONFIG SET failed (possibly related to argument 'import-mode') - \
        argument must be 'yes' or 'no'\r\n";
    for (mode, reply, shown) in [
        ("yes", OK, "yes"),
        ("1", error, "yes"),
        ("NO", OK, "no"),
        ("Yes", OK, "yes"),
        ("on", error, "yes"),
        ("no", OK, "no"),
    ] {
        run(
            &mut connection,
            &format!("CONFIG SET import-mode {mode}"),
            reply,
        );
        let shown = array(&["import-mode", shown]);
        run(&mut connection, "CONFIG GET import-mode", &shown);
    }
}

#[test]
fn source_needs_the_mode() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "CLIENT IMPORT-SOURCE ON", NOT_IMPORTING);
    run(&mut connection, "CLIENT IMPORT-SOURCE maybe", NOT_IMPORTING);
    run(&mut connection, "CLIENT IMPORT-SOURCE OFF", OK);
    assert_eq!(flags(&mut connection), "N");
    set_mode(&mut connection, "yes");
    run(&mut connection, "CLIENT IMPORT-SOURCE maybe", SYNTAX);
    assert_eq!(flags(&mut connection), "N");
    run(&mut connection, "client import-source on", OK);
    assert_eq!(flags(&mut connection), "I");
    run(&mut connection, "CLIENT IMPORT-SOURCE maybe", SYNTAX);
    assert_eq!(flags(&mut connection), "I");
    set_mode(&mut connection, "no");
    assert_eq!(flags(&mut connection), "I");
    run(&mut connection, "CLIENT IMPORT-SOURCE OFF", OK);
    assert_eq!(flags(&mut connection), "N");
    for line in ["CLIENT IMPORT-SOURCE", "CLIENT IMPORT-SOURCE ON ON"] {
        let error = b"-ERR wrong number of arguments for 'client|import-source' command\r\n";
        run(&mut connection, line, error);
    }
}

#[test]
fn clients_are_found_by_the_flag() {
    let (_server, mut other, mut source) = start();
    source.send(&request(&[b"CLIENT", b"ID"]));
    let id = read_line(&mut source);
    for list in ["FLAGS I", &format!("ID {}", id[1..].trim_end())] {
        let line = format!("CLIENT LIST {list}");
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        other.send(&request(&words));
        let start = read_line(&mut other);
        let length: usize = start[1..].trim_end().parse().unwrap();
        let found = String::from_utf8(other.receive_exactly(length + 2)).unwrap();
        assert_eq!(found.trim_end().lines().count(), 1, "{found}");
        assert!(found.contains(" flags=I "), "{found}");
    }
}

#[test]
fn ended_keys_stay_for_the_source() {
    let (_server, mut other, mut source) = start();
    let_end(&mut other, "key");
    for (line, reply) in [
        ("GET key", MISSING),
        ("TTL key", b":-2\r\n"),
        ("EXISTS key", ZERO),
        ("KEYS *", b"*0\r\n"),
        ("DBSIZE", ONE),
    ] {
        run(&mut other, line, reply);
    }
    for (line, reply) in [
        ("TTL key", ZERO),
        ("PTTL key", ZERO),
        ("EXISTS key", ONE),
        ("GET key", VALUE),
        ("STRLEN key", ONE),
        ("MGET key none", b"*2\r\n$1\r\n1\r\n$-1\r\n"),
        ("KEYS *", b"*1\r\n$3\r\nkey\r\n"),
        (
            "SCAN 0 COUNT 10000",
            b"*2\r\n$1\r\n0\r\n*1\r\n$3\r\nkey\r\n",
        ),
        ("RANDOMKEY", b"$3\r\nkey\r\n"),
        ("TYPE key", b"+string\r\n"),
        ("INCR key", b":2\r\n"),
        ("DBSIZE", ONE),
    ] {
        run(&mut source, line, reply);
    }
    run(&mut other, "GET key", MISSING);
    run(&mut source, "PERSIST key", ONE);
    run(&mut other, "GET key", b"$1\r\n2\r\n");
    run(&mut source, "DEL key", ONE);
    run(&mut other, "DBSIZE", ZERO);
}

#[test]
fn ended_keys_stay_in_transactions_and_scripts_of_the_source() {
    let (_server, mut other, mut source) = start();
    let_end(&mut other, "key");
    let script = "EVAL return(redis.call('GET',KEYS[1])) 1 key";
    for (connection, reply) in [(&mut source, VALUE), (&mut other, MISSING)] {
        run(connection, script, reply);
        run(connection, "MULTI", OK);
        run(connection, "GET key", QUEUED);
        run(connection, "EXEC", &[b"*1\r\n", reply].concat());
    }
}

#[test]
fn keys_written_after_their_end_stay() {
    let (_server, mut other, mut source) = start();
    for (line, reply) in [
        ("SET a 1", OK),
        ("EXPIREAT a 1", ONE),
        ("SET b 1", OK),
        ("PEXPIRE b -10", ONE),
        ("SET c 1 EXAT 1", OK),
        ("DBSIZE", b":3\r\n"),
    ] {
        run(&mut other, line, reply);
    }
    run(&mut source, "MGET a b c", &array(&["1", "1", "1"]));
    run(&mut other, "SET a 2 KEEPTTL", OK);
    set_mode(&mut other, "no");
    wait_for_size(&mut other, 1);
}

#[test]
fn source_sees_ended_keys_only_in_the_mode() {
    let (_server, mut other, mut source) = start();
    let_end(&mut other, "key");
    run(&mut source, "GET key", VALUE);
    run(&mut source, "CLIENT IMPORT-SOURCE OFF", OK);
    run(&mut source, "GET key", MISSING);
    run(&mut source, "CLIENT IMPORT-SOURCE ON", OK);
    run(&mut source, "GET key", VALUE);
    set_mode(&mut other, "no");
    run(&mut source, "GET key", MISSING);
    wait_for_size(&mut source, 0);
}

#[test]
fn reset_ends_the_import() {
    let (_server, mut other, mut source) = start();
    let_end(&mut other, "key");
    run(&mut source, "GET key", VALUE);
    run(&mut source, "RESET", b"+RESET\r\n");
    assert_eq!(flags(&mut source), "N");
    run(&mut source, "GET key", MISSING);
}

#[test]
fn ended_fields_stay_for_the_source() {
    let (_server, mut other, mut source) = start();
    run(&mut other, "HSET hash a 1 b 2", b":2\r\n");
    run(&mut other, "HPEXPIRE hash 1 FIELDS 1 a", b"*1\r\n:1\r\n");
    sleep(PAUSE);
    run(&mut other, "HGET hash a", MISSING);
    run(&mut source, "HGET hash a", VALUE);
    run(&mut other, "HEXPIREAT hash 1 FIELDS 1 b", b"*1\r\n:1\r\n");
    run(&mut source, "HMGET hash a b", &array(&["1", "2"]));
    set_mode(&mut other, "no");
    wait_for_size(&mut other, 0);
}

#[test]
fn no_key_leaves_at_the_memory_limit() {
    let (_server, mut other, mut source) = start();
    run(&mut other, "CONFIG SET maxmemory-policy allkeys-lru", OK);
    run(&mut other, "SET key 1", OK);
    run(&mut other, "CONFIG SET maxmemory 1", OK);
    sleep(10 * PAUSE);
    run(&mut other, "SET other 1", OUT_OF_MEMORY);
    run(&mut source, "SET other 1", OUT_OF_MEMORY);
    run(&mut other, "GET key", VALUE);
    run(&mut other, "CONFIG SET maxmemory 0", OK);
    run(&mut other, "SET other 1", OK);
}

#[test]
fn others_write_ended_keys_anew() {
    let (_server, mut other, mut source) = start();
    for (line, reply, read, shown) in [
        ("INCR key", ONE, "GET key", VALUE),
        ("APPEND key 1", ONE, "GET key", VALUE),
        ("SETNX key 1", ONE, "GET key", VALUE),
        ("SETRANGE key 0 1", ONE, "GET key", VALUE),
        ("LPUSH key a", ONE, "LLEN key", ONE),
        ("SADD key a", ONE, "SCARD key", ONE),
        ("HSET key a 1", ONE, "HLEN key", ONE),
        ("ZADD key 1 a", ONE, "ZCARD key", ONE),
        ("PFADD key a", ONE, "PFCOUNT key", ONE),
        ("SETBIT key 1 1", ZERO, "STRLEN key", ONE),
    ] {
        run(&mut other, "DEL key", ZERO);
        let_end(&mut other, "key");
        run(&mut other, line, reply);
        for connection in [&mut other, &mut source] {
            run(connection, read, shown);
            run(connection, "TTL key", b":-1\r\n");
        }
        run(&mut other, "DBSIZE", ONE);
        run(&mut other, "DEL key", ONE);
    }
    let_end(&mut other, "key");
    for (line, reply) in [
        ("EXPIRE key 100", ZERO),
        ("PERSIST key", ZERO),
        ("RENAME key new", b"-ERR no such key\r\n"),
        ("LPUSHX key a", ZERO),
        ("SET key 2 XX", MISSING),
    ] {
        run(&mut other, line, reply);
    }
}
