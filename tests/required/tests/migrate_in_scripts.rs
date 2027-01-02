use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::thread::{JoinHandle, sleep, spawn};
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, free_port, request, run, start_server};
use support::{start_server_with, until_closed};

const NONE: &[u8] = b":0\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const UNREAD: &[u8] = b"-ERR DUMP payload version or checksum are wrong\r\n";
const OWN_FORM: u8 = 1;
const NOT_ANSWERED: &str = "-IOERR error or timeout reading to target instance\r\n";
const BUSY: &str =
    "-ERR Target instance replied with error: BUSYKEY Target key name already exists.\r\n";
const LIMIT: Duration = Duration::from_millis(600);
const LATE: Duration = Duration::from_millis(1500);
const LONGEST_WAIT: Duration = Duration::from_secs(12);
const PAUSE: Duration = Duration::from_millis(5);
const CALL: &str = "return redis.pcall('MIGRATE', '127.0.0.1', unpack(ARGV))";

fn send_script(connection: &mut Connection, script: &str, keys: &[&str], words: &str) {
    let count = keys.len().to_string();
    let mut line = vec!["EVAL", script, &count];
    line.extend(keys);
    line.extend(words.split(' '));
    let line: Vec<_> = line.into_iter().map(str::as_bytes).collect();
    connection.send(&request(&line));
}

fn call(connection: &mut Connection, keys: &[&str], words: &str, reply: &str) {
    send_script(connection, CALL, keys, words);
    connection.expect_reply(reply.as_bytes());
}

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap()
}

fn with_target(exchanges: impl FnOnce(&mut Connection, u16, &mut Connection)) {
    let [source, target] = [(); 2].map(|()| start_server());
    let mut there = target.connect("there");
    exchanges(&mut source.connect("here"), target.port(), &mut there);
}

fn read_length(stream: &mut BufReader<TcpStream>) -> Option<usize> {
    let mut line = String::new();
    stream.read_line(&mut line).ok()?;
    line.trim_end().get(1..)?.parse().ok()
}

fn read_request(stream: &mut BufReader<TcpStream>) -> Option<Vec<Vec<u8>>> {
    let count = read_length(stream)?;
    let words = (0..count).map(|_| {
        let mut word = vec![0; read_length(stream)? + 2];
        stream.read_exact(&mut word).ok()?;
        word.truncate(word.len() - 2);
        Some(word)
    });
    words.collect()
}

fn take_keys(target: &TcpListener) -> Vec<String> {
    let mut stream = BufReader::new(target.accept().unwrap().0);
    let mut taken = Vec::new();
    while let Some(words) = read_request(&mut stream) {
        let is_key = words[0].starts_with(b"RESTORE");
        let is_unread = is_key && words[3][0] == OWN_FORM;
        if is_key && !is_unread {
            taken.push(String::from_utf8(words[1].clone()).unwrap());
        }
        let reply = [OK, UNREAD][usize::from(is_unread)];
        stream.get_mut().write_all(reply).unwrap();
        // Valkey keeps the connection for later.
        let limit = Some(Duration::from_secs(1));
        stream.get_ref().set_read_timeout(limit).unwrap();
    }
    taken
}

fn listen() -> (TcpListener, u16) {
    let target = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = target.local_addr().unwrap().port();
    (target, port)
}

fn start_target() -> (u16, JoinHandle<Vec<String>>) {
    let (target, port) = listen();
    (port, spawn(move || take_keys(&target)))
}

#[test]
fn a_script_moves_a_key() {
    with_target(|here, port, there| {
        run(here, "SET one 1", OK);
        call(here, &["one"], &format!("{port} one 0 4000"), "+OK\r\n");
        run(here, "EXISTS one", NONE);
        run(there, "GET one", b"$1\r\n1\r\n");
        call(here, &["one"], &format!("{port} one 0 4000"), "+NOKEY\r\n");
        run(here, "SET one 2", OK);
        call(here, &["one"], &format!("{port} one 0 4000"), BUSY);
        run(here, "GET one", b"$1\r\n2\r\n");
        let words = format!("{port} one 0 4000 COPY REPLACE");
        call(here, &["one"], &words, "+OK\r\n");
        run(here, "GET one", b"$1\r\n2\r\n");
        run(there, "GET one", b"$1\r\n2\r\n");
        call(here, &["one"], &format!("{port} one 3 4000"), "+OK\r\n");
        run(here, "EXISTS one", NONE);
        run(there, "SELECT 3", OK);
        run(there, "GET one", b"$1\r\n2\r\n");
    });
}

#[test]
fn a_script_moves_several_keys() {
    with_target(|here, port, there| {
        run(here, "MSET a 1 b 2 c 3", OK);
        run(there, "SET b other", OK);
        let keys = ["a", "b", "c", "missing"];
        let words = format!("{port}  0 4000 KEYS a b c missing");
        call(here, &keys, &words, BUSY);
        run(here, "MGET a b c", b"*3\r\n$-1\r\n$1\r\n2\r\n$-1\r\n");
        let reply = b"*3\r\n$1\r\n1\r\n$5\r\nother\r\n$1\r\n3\r\n";
        run(there, "MGET a b c", reply);
        call(
            here,
            &keys,
            &words.replace(" KEYS", " REPLACE KEYS"),
            "+OK\r\n",
        );
        run(there, "GET b", b"$1\r\n2\r\n");
        run(here, "DBSIZE", NONE);
    });
}

#[test]
fn a_script_moves_large_values() {
    with_target(|here, port, there| {
        for key in ["large:1", "large:2", "large:3"] {
            run(here, &format!("SETRANGE {key} 2999999 x"), b":3000000\r\n");
        }
        let words = format!("{port}  0 10000 KEYS large:1 large:2 large:3");
        call(here, &[], &words, "+OK\r\n");
        run(here, "DBSIZE", NONE);
        for key in ["large:1", "large:2", "large:3"] {
            run(there, &format!("STRLEN {key}"), b":3000000\r\n");
        }
    });
}

#[test]
fn the_rest_of_the_script_sees_the_key_gone() {
    with_target(|here, port, there| {
        let script = "redis.call('SET', KEYS[1], 5)
            local reply = redis.call('MIGRATE', '127.0.0.1', ARGV[1], KEYS[1], 0, 4000)
            return {reply, redis.call('EXISTS', KEYS[1]), redis.call('INCR', KEYS[1])}";
        send_script(here, script, &["number"], &port.to_string());
        here.expect_reply(b"*3\r\n+OK\r\n:0\r\n:1\r\n");
        run(there, "GET number", b"$1\r\n5\r\n");
        run(here, "MULTI", OK);
        send_script(
            here,
            CALL,
            &["number"],
            &format!("{port} number 0 4000 REPLACE"),
        );
        here.expect_reply(QUEUED);
        run(here, "GET number", QUEUED);
        run(here, "EXEC", &[b"*2\r\n+OK\r\n", MISSING].concat());
        run(there, "GET number", b"$1\r\n1\r\n");
    });
}

#[test]
fn a_function_moves_a_key() {
    with_target(|here, port, there| {
        let library = b"#!lua name=moves\nredis.register_function('move', function(keys, args)
            return redis.call('MIGRATE', '127.0.0.1', args[1], keys[1], 0, 4000) end)";
        here.send(&request(&[b"FUNCTION", b"LOAD", library]));
        here.expect_reply(b"$5\r\nmoves\r\n");
        run(here, "SET one 1", OK);
        run(here, &format!("FCALL move 1 one {port}"), OK);
        run(here, "EXISTS one", NONE);
        run(there, "GET one", b"$1\r\n1\r\n");
    });
}

#[test]
fn errors_of_the_words() {
    let server = start_server();
    let here = &mut server.connect("here");
    run(here, "SET one 1", OK);
    let number = "-ERR value is not an integer or out of range\r\n";
    call(here, &["one"], "1 one x 4000", number);
    call(
        here,
        &["one"],
        "1 one 0 4000 OTHER",
        "-ERR syntax error\r\n",
    );
    let count = "-ERR Wrong number of args calling command from script\r\n";
    call(here, &["one"], "1 one 0", count);
    let words = b"1 one 0 4000".split(|byte| *byte == b' ');
    let line = [&b"EVAL_RO"[..], CALL.as_bytes(), b"1", b"one"];
    here.send(&request(&line.into_iter().chain(words).collect::<Vec<_>>()));
    here.expect_reply(b"-ERR Write commands are not allowed from read-only scripts.\r\n");
    let gone = free_port().unwrap();
    let error = "-IOERR error or timeout writing to target instance\r\n";
    call(here, &["one"], &format!("{gone} one 0 4000"), error);
    run(here, "GET one", b"$1\r\n1\r\n");
}

#[test]
fn a_silent_target_holds_the_others_no_longer_than_its_time() {
    let server = start_server();
    let (here, other) = (&mut server.connect("here"), &mut server.connect("other"));
    let (target, port) = listen();
    run(here, "SET one 1", OK);
    let start = Instant::now();
    let limit = LIMIT.as_millis();
    send_script(here, CALL, &["one"], &format!("{port} one 0 {limit}"));
    let _taken = target.accept().unwrap();
    run(other, "INCR one", b":2\r\n");
    assert!(start.elapsed() < LATE, "{:?}", start.elapsed());
    here.expect_reply(NOT_ANSWERED.as_bytes());
    assert!(start.elapsed() >= LIMIT, "{:?}", start.elapsed());
}

#[test]
fn a_target_that_is_slow_to_answer() {
    let server = start_server();
    let (here, other) = (&mut server.connect("here"), &mut server.connect("other"));
    let (target, port) = listen();
    run(here, "SET one 1", OK);
    let start = Instant::now();
    let limit = LIMIT.as_millis();
    send_script(here, CALL, &["one"], &format!("{port} one 0 {limit}"));
    let mut taken = target.accept().unwrap().0;
    sleep(LIMIT / 2);
    taken.write_all(OK).unwrap();
    run(other, "INCR one", b":2\r\n");
    assert!(start.elapsed() < LATE, "{:?}", start.elapsed());
    here.expect_reply(NOT_ANSWERED.as_bytes());
}

#[test]
fn two_servers_send_to_each_other() {
    let servers = [(); 2].map(|()| start_server());
    let mut connections = servers.each_ref().map(|server| server.connect("one"));
    let ports = [servers[1].port(), servers[0].port()];
    for round in 0..3 {
        let keys = [format!("key:{round}"), format!("key:{round}")];
        for (connection, key) in connections.iter_mut().zip(&keys) {
            run(connection, &format!("SET {key} value"), OK);
        }
        let start = Instant::now();
        let limit = LIMIT.as_millis();
        for ((connection, key), port) in connections.iter_mut().zip(&keys).zip(ports) {
            let words = format!("{port} {key} 0 {limit} REPLACE");
            send_script(connection, CALL, &[key], &words);
        }
        for connection in &mut connections {
            let line = receive_line(connection);
            assert!(line == "+OK\r\n" || line == NOT_ANSWERED, "{line}");
        }
        assert!(start.elapsed() < LATE * 2, "{:?}", start.elapsed());
        for connection in &mut connections {
            run(connection, "PING", b"+PONG\r\n");
        }
    }
}

#[test]
fn a_script_moves_keys_to_a_server_that_reads_only_the_form_of_valkey() {
    until_closed(|connection| {
        run(connection, "MSET form:1 a form:2 b", OK);
        let (port, target) = start_target();
        let words = format!("{port}  0 4000 KEYS form:1 form:2");
        call(connection, &["form:1", "form:2"], &words, "+OK\r\n");
        run(connection, "EXISTS form:1 form:2", NONE);
        assert_eq!(target.join().unwrap(), ["form:1", "form:2"]);
        connection.send(&request(&[b"QUIT"]));
        connection.expect_reply(OK);
    });
}

fn start_cluster() -> (OwnServer, Connection) {
    let port = free_port().unwrap().to_string();
    let mut arguments = vec!["--cluster-enabled", "yes", "--cluster-port", &port];
    arguments.extend(["--cluster-config-file", "nodes.conf"]);
    let server = start_server_with(&arguments, &[]);
    let mut connection = server.connect("");
    run(&mut connection, "CLUSTER ADDSLOTSRANGE 0 16383", OK);
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        connection.send(&request(&[b"SET", b"{a}1", b"1"]));
        if receive_line(&mut connection) == "+OK\r\n" {
            return (server, connection);
        }
        assert!(Instant::now() < deadline, "the cluster is not up");
        sleep(PAUSE);
    }
}

#[test]
fn a_script_moves_keys_in_a_cluster() {
    let (_server, mut connection) = start_cluster();
    run(&mut connection, "SET {a}2 2", OK);
    let (port, target) = start_target();
    let words = format!("{port}  0 4000 KEYS {{a}}1 {{a}}2");
    call(&mut connection, &["{a}1", "{a}2"], &words, "+OK\r\n");
    run(&mut connection, "EXISTS {a}1 {a}2", NONE);
    assert_eq!(target.join().unwrap(), ["{a}1", "{a}2"]);
}

#[test]
fn the_password_is_hidden_in_the_log() {
    let server = start_server();
    let here = &mut server.connect("here");
    run(here, "CONFIG SET commandlog-execution-slower-than 0", OK);
    let words = "9999 missing 9 100 AUTH2 user password";
    call(here, &[], words, "+NOKEY\r\n");
    here.send(&request(&[b"COMMANDLOG", b"GET", b"2", b"slow"]));
    let (log, _) = here.receive_for(Duration::from_millis(300));
    let log = String::from_utf8(log).unwrap();
    let shown = "$5\r\nAUTH2\r\n$10\r\n(redacted)\r\n$10\r\n(redacted)\r\n";
    assert!(log.contains(shown), "{log}");
    run(here, "SET one 1", OK);
    let words = "1 one 0 100 AUTH password";
    let error = "-IOERR error or timeout writing to target instance\r\n";
    call(here, &["one"], words, error);
}
