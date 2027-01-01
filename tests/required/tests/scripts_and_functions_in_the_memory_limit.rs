use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, OwnServer, bulk, exchange, request, run, start_server, start_server_with,
};

const SIZE: usize = 1_000_000;
const MOST: usize = 100;
const KEYS: usize = 20;
const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const OUT_OF_MEMORY: &str = "-OOM command not allowed when used memory > 'maxmemory'.";
const HASH_OF_ONE: &str = "e0e1f9fabfc9d4800c877a703b823ac0578ff8db";
const NOT_FOUND: &[u8] = b"-ERR Function not found\r\n";

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn ask(connection: &mut Connection, words: &[&[u8]]) -> Vec<u8> {
    connection.send(&request(words));
    let line = receive_line(connection);
    let Some(size) = line.strip_prefix('$') else {
        return line.into();
    };
    let size = size.parse::<usize>().unwrap();
    let mut text = connection.receive_exactly(size + 2);
    text.truncate(size);
    text
}

fn is_valkey(connection: &mut Connection) -> bool {
    let text = ask(connection, &[b"INFO", b"server"]);
    String::from_utf8(text)
        .unwrap()
        .contains("server_name:valkey")
}

fn start_limited(limit: &str, policy: &str) -> (OwnServer, Connection) {
    let server = start_server();
    let mut connection = server.connect("");
    let line = format!("CONFIG SET maxmemory-policy {policy} maxmemory {limit}");
    run(&mut connection, &line, OK);
    (server, connection)
}

fn script(number: usize) -> String {
    format!("local text = '{}' return {number}", "x".repeat(SIZE))
}

fn library(name: &str) -> String {
    let text = "x".repeat(SIZE);
    format!(
        "#!lua name={name}\nlocal text = '{text}' redis.register_function{{\
         function_name='{name}', callback=function() return 1 end, flags={{'no-writes'}}}}"
    )
}

fn load_script(connection: &mut Connection, number: usize) -> String {
    let reply = ask(connection, &[b"SCRIPT", b"LOAD", script(number).as_bytes()]);
    String::from_utf8(reply).unwrap()
}

fn load_library(connection: &mut Connection, name: &str) -> String {
    let code = library(name);
    let reply = ask(connection, &[b"FUNCTION", b"LOAD", code.as_bytes()]);
    String::from_utf8(reply).unwrap()
}

fn fill(mut load: impl FnMut(usize) -> String) -> Vec<String> {
    let mut taken = Vec::new();
    for number in 0..MOST {
        let reply = load(number);
        if reply.starts_with('-') {
            assert_eq!(reply, OUT_OF_MEMORY);
            return taken;
        }
        taken.push(reply);
    }
    panic!("all {MOST} texts are taken");
}

fn set_value(connection: &mut Connection, key: &str, size: usize) -> Vec<u8> {
    let value = vec![b'v'; size];
    ask(connection, &[b"SET", key.as_bytes(), &value])
}

fn wait_until_taken(mut ask: impl FnMut() -> Vec<u8>) {
    let deadline = Instant::now() + PATIENCE;
    while ask().starts_with(b"-") {
        assert!(Instant::now() < deadline, "the memory is not given back");
        sleep(PAUSE);
    }
}

fn set_keys(connection: &mut Connection, name: &str) {
    for number in 0..KEYS {
        assert_eq!(
            set_value(connection, &format!("{name}{number}"), SIZE),
            b"+OK"
        );
    }
}

fn count_keys(connection: &mut Connection) -> usize {
    let reply = String::from_utf8(ask(connection, &[b"DBSIZE"])).unwrap();
    reply[1..].parse().unwrap()
}

#[test]
fn scripts_over_the_limit_are_refused() {
    let (_server, mut connection) = start_limited("0", "noeviction");
    let refused = load_script(&mut connection, MOST);
    run(&mut connection, "SCRIPT FLUSH SYNC", OK);
    run(&mut connection, "CONFIG SET maxmemory 64mb", OK);
    let taken = fill(|number| load_script(&mut connection, number));
    assert!(taken.len() >= 10, "only {} scripts are taken", taken.len());
    run(&mut connection, "CONFIG SET maxmemory 20mb", OK);
    assert_eq!(load_script(&mut connection, MOST), OUT_OF_MEMORY);
    let line = format!(
        "SCRIPT EXISTS {refused} {} {}",
        taken[0],
        taken[taken.len() - 1]
    );
    run(&mut connection, &line, b"*3\r\n:0\r\n:1\r\n:1\r\n");
    let reply = set_value(&mut connection, "key", 3 * SIZE);
    assert_eq!(reply, OUT_OF_MEMORY.as_bytes());
    run(&mut connection, "SCRIPT FLUSH SYNC", OK);
    wait_until_taken(|| set_value(&mut connection, "key", 3 * SIZE));
    wait_until_taken(|| load_script(&mut connection, MOST).into());
}

#[test]
fn functions_over_the_limit_are_refused() {
    let (_server, mut connection) = start_limited("0", "noeviction");
    assert_eq!(load_library(&mut connection, "saved"), "saved");
    let saved = ask(&mut connection, &[b"FUNCTION", b"DUMP"]);
    run(&mut connection, "FUNCTION FLUSH SYNC", OK);
    run(&mut connection, "CONFIG SET maxmemory 64mb", OK);
    let taken = fill(|number| load_library(&mut connection, &format!("f{number}")));
    assert!(
        taken.len() >= 10,
        "only {} libraries are taken",
        taken.len()
    );
    run(&mut connection, "CONFIG SET maxmemory 20mb", OK);
    let restore: [&[u8]; 3] = [b"FUNCTION", b"RESTORE", &saved];
    assert_eq!(ask(&mut connection, &restore), OUT_OF_MEMORY.as_bytes());
    run(&mut connection, "FCALL_RO saved 0", NOT_FOUND);
    run(
        &mut connection,
        &format!("FCALL_RO f{} 0", taken.len()),
        NOT_FOUND,
    );
    run(&mut connection, "FCALL_RO f0 0", b":1\r\n");
    run(&mut connection, "CONFIG SET maxmemory 64mb", OK);
    for name in &taken[1..6] {
        run(&mut connection, &format!("FUNCTION DELETE {name}"), OK);
    }
    wait_until_taken(|| ask(&mut connection, &restore));
    run(&mut connection, "FCALL_RO saved 0", b":1\r\n");
    run(&mut connection, "FUNCTION FLUSH SYNC", OK);
    wait_until_taken(|| load_library(&mut connection, "saved").into());
}

#[test]
fn registrations_remove_no_keys() {
    let (_server, mut connection) = start_limited("64mb", "allkeys-lru");
    if is_valkey(&mut connection) {
        return;
    }
    set_keys(&mut connection, "key");
    let scripts = fill(|number| load_script(&mut connection, number));
    let names = |number| format!("f{number}");
    fill(|number| load_library(&mut connection, &names(number)));
    assert!(scripts.len() >= 10, "{} scripts are taken", scripts.len());
    assert_eq!(count_keys(&mut connection), KEYS);
    set_keys(&mut connection, "more");
    let left = count_keys(&mut connection);
    assert!((10..2 * KEYS).contains(&left), "{left} keys are left");
    run(&mut connection, "EXISTS more19", b":1\r\n");
    let line = format!("EVALSHA {} 0", scripts[0]);
    run(&mut connection, &line, b":0\r\n");
}

#[test]
fn a_library_can_be_replaced_by_a_smaller_one() {
    let (_server, mut connection) = start_limited("64mb", "allkeys-lru");
    if is_valkey(&mut connection) {
        return;
    }
    fill(|number| load_library(&mut connection, &format!("f{number}")));
    let small = b"#!lua name=f0\nredis.register_function('f0', function() return 2 end)";
    let load = request(&[b"FUNCTION", b"LOAD", b"REPLACE", small]);
    exchange(&mut connection, &load, &bulk(b"f0"));
    run(&mut connection, "FCALL f0 0", b":2\r\n");
    assert_eq!(load_library(&mut connection, "next"), "next");
}

#[test]
fn keys_stay_when_scripts_alone_are_over_the_limit() {
    let (_server, mut connection) = start_limited("0", "allkeys-lru");
    if is_valkey(&mut connection) {
        return;
    }
    set_keys(&mut connection, "key");
    for number in 0..10 {
        load_script(&mut connection, number);
    }
    run(&mut connection, "CONFIG SET maxmemory 10mb", OK);
    for _ in 0..10 {
        let reply = set_value(&mut connection, "other", 1);
        assert_eq!(reply, OUT_OF_MEMORY.as_bytes());
    }
    assert_eq!(count_keys(&mut connection), KEYS);
    run(&mut connection, "EVAL return(1) 0", b":1\r\n");
    run(&mut connection, "DEL key0", b":1\r\n");
    run(&mut connection, "SCRIPT FLUSH", OK);
    assert_eq!(set_value(&mut connection, "other", 1), b"+OK");
    let left = count_keys(&mut connection);
    assert!((5..KEYS).contains(&left), "{left} keys are left");
}

#[test]
fn texts_of_eval_are_outside_of_the_limit() {
    let (_server, mut connection) = start_limited("64mb", "allkeys-lru");
    if is_valkey(&mut connection) {
        return;
    }
    set_keys(&mut connection, "key");
    fill(|number| load_script(&mut connection, number));
    for number in MOST..MOST + 20 {
        let eval = request(&[b"EVAL", script(number).as_bytes(), b"0"]);
        exchange(&mut connection, &eval, format!(":{number}\r\n").as_bytes());
    }
    assert_eq!(load_script(&mut connection, MOST), OUT_OF_MEMORY);
    let eval = request(&[b"EVAL", script(MOST).as_bytes(), b"0"]);
    exchange(&mut connection, &eval, format!(":{MOST}\r\n").as_bytes());
    assert_eq!(count_keys(&mut connection), KEYS);
    run(&mut connection, "EVAL return(1) 0", b":1\r\n");
    let load = request(&[b"SCRIPT", b"LOAD", b"return 1"]);
    exchange(&mut connection, &load, &bulk(HASH_OF_ONE.as_bytes()));
}

fn load_five(connection: &mut Connection) {
    for number in 0..5 {
        let name = format!("f{number}");
        assert_eq!(load_library(connection, &name), name);
    }
}

fn wait_for_five(connection: &mut Connection) {
    for number in 0..5 {
        let name = format!("f{number}");
        wait_until_taken(|| ask(connection, &[b"FCALL_RO", name.as_bytes(), b"0"]));
    }
}

#[test]
fn functions_of_a_saved_file_are_not_refused() {
    let server = start_server_with(&[], &[("MAX_MEMORY", "4mb")]);
    let mut connection = server.connect("");
    run(&mut connection, "CONFIG SET maxmemory 64mb", OK);
    load_five(&mut connection);
    run(&mut connection, "SAVE", OK);
    server.start_again();
    let mut connection = server.connect("started again: ");
    wait_for_five(&mut connection);
    let reply = load_library(&mut connection, "more");
    assert_eq!(reply, OUT_OF_MEMORY);
}

#[test]
fn functions_of_a_primary_are_not_refused() {
    let primary = start_server();
    let mut writer = primary.connect("primary: ");
    load_five(&mut writer);
    let (_replica, mut reader) = start_limited("4mb", "allkeys-lru");
    let line = format!("REPLICAOF 127.0.0.1 {}", primary.port());
    run(&mut reader, &line, OK);
    wait_for_five(&mut reader);
    assert_eq!(load_library(&mut writer, "later"), "later");
    wait_until_taken(|| ask(&mut reader, &[b"FCALL_RO", b"later", b"0"]));
    run(&mut reader, "REPLICAOF NO ONE", OK);
    assert_eq!(load_library(&mut reader, "more"), OUT_OF_MEMORY);
    run(&mut reader, "FCALL_RO f0 0", b":1\r\n");
}
