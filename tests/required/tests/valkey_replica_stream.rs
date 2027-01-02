use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const OTHER_ID: &str = "0123456789012345678901234567890123456789";
const LARGE: usize = 1 << 20;

struct Replica {
    stream: BufReader<TcpStream>,
    id: String,
    offset: usize,
}

impl Replica {
    fn connect(server: &OwnServer, options: &str) -> Replica {
        let stream = TcpStream::connect(("127.0.0.1", server.port())).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        let mut replica = Replica {
            stream: BufReader::new(stream),
            id: String::new(),
            offset: 0,
        };
        replica.ask("PING", "+PONG");
        replica.ask("REPLCONF listening-port 7777", "+OK");
        replica.ask(&format!("REPLCONF {options}"), "+OK");
        replica.ask("REPLCONF version 9.2.2", "+OK");
        replica
    }

    fn send(&mut self, line: &str) {
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        self.stream.get_mut().write_all(&request(&words)).unwrap();
    }

    fn ask(&mut self, line: &str, reply: &str) {
        self.send(line);
        assert_eq!(self.read_line(), reply, "{line}");
    }

    fn read_line(&mut self) -> String {
        let deadline = Instant::now() + PATIENCE;
        let mut line = String::new();
        while line.trim_end().is_empty() {
            assert!(Instant::now() < deadline, "no line comes");
            line.clear();
            assert!(self.stream.read_line(&mut line).unwrap() > 0, "closed");
        }
        line.trim_end().into()
    }

    fn start_copy(&mut self) {
        self.send("PSYNC ? -1");
        let line = self.read_line();
        let words: Vec<_> = line.split(' ').collect();
        assert_eq!((words[0], words.len()), ("+FULLRESYNC", 3), "{line}");
        assert_eq!(words[1].len(), 40);
        self.id = words[1].into();
        self.offset = words[2].parse().unwrap();
    }

    fn read_file(&mut self) -> Vec<u8> {
        let head = self.read_line();
        let mut file = Vec::new();
        if let Some(mark) = head.strip_prefix("$EOF:") {
            assert_eq!(mark.len(), 40);
            while !file.ends_with(mark.as_bytes()) {
                let end = mark.as_bytes()[39];
                assert!(
                    self.stream.read_until(end, &mut file).unwrap() > 0,
                    "closed"
                );
            }
            file.truncate(file.len() - 40);
        } else {
            file.resize(head[1..].parse().unwrap(), 0);
            self.stream.read_exact(&mut file).unwrap();
        }
        file
    }

    fn confirm(&mut self) {
        self.send(&format!("REPLCONF ACK {}", self.offset));
    }

    fn copy(server: &OwnServer) -> (Replica, Vec<u8>) {
        let mut replica = Replica::connect(server, "capa eof capa psync2");
        replica.start_copy();
        let file = replica.read_file();
        replica.confirm();
        (replica, file)
    }

    fn read_length(&mut self) -> usize {
        let mut line = String::new();
        assert!(self.stream.read_line(&mut line).unwrap() > 0, "closed");
        self.offset += line.len();
        line[1..].trim_end().parse().unwrap()
    }

    fn read_change(&mut self) -> String {
        let deadline = Instant::now() + PATIENCE;
        loop {
            assert!(Instant::now() < deadline, "no change comes");
            let count = self.read_length();
            let mut words = Vec::new();
            for _ in 0..count {
                let mut word = vec![0; self.read_length() + 2];
                self.stream.read_exact(&mut word).unwrap();
                self.offset += word.len();
                words.push(word[..word.len() - 2].escape_ascii().to_string());
            }
            if !words[0].eq_ignore_ascii_case("PING") && words[0] != "REPLCONF" {
                return words.join(" ");
            }
        }
    }

    // Valkey starts the stream at the first offset that comes when the copy has ended for it.
    fn wait_until_online(&mut self, connection: &mut Connection) {
        wait_until(|| ask_text(connection, "INFO replication").contains("state=online"));
        if is_valkey(connection) {
            self.confirm();
        }
    }

    fn read_to_end(&mut self) {
        let deadline = Instant::now() + PATIENCE;
        let mut bytes = vec![0; LARGE];
        while self.stream.read(&mut bytes).is_ok_and(|count| count > 0) {
            assert!(Instant::now() < deadline, "the link does not end");
        }
    }

    fn expect(&mut self, changes: &[&str]) {
        for change in changes {
            assert_eq!(self.read_change(), *change);
        }
    }
}

fn ask_text(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n") {
        head.extend(connection.receive_exactly(1));
    }
    let length: usize = String::from_utf8_lossy(&head)[1..]
        .trim_end()
        .parse()
        .unwrap();
    String::from_utf8(connection.receive_exactly(length + 2)).unwrap()
}

fn is_valkey(connection: &mut Connection) -> bool {
    ask_text(connection, "INFO server").contains("server_name:valkey")
}

fn wait_until(mut is_done: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !is_done() {
        assert!(Instant::now() < deadline, "it does not happen");
        sleep(PAUSE);
    }
}

fn run_all(connection: &mut Connection, lines: &[&str]) {
    for line in lines {
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        connection.send(&[request(&words), request(&[b"PING"])].concat());
        let mut reply = Vec::new();
        while !reply.ends_with(b"+PONG\r\n") {
            reply.extend(connection.receive_exactly(1));
        }
        assert!(!reply.starts_with(b"-"), "{line}: {}", reply.escape_ascii());
    }
}

// Valkey gives on the line itself, and hotkeep may do so too.
fn expect_changes(steps: &[(&str, &[&str])]) {
    let server = start_server();
    let mut connection = server.connect("");
    let is_valkey = is_valkey(&mut connection);
    let (mut replica, _) = Replica::copy(&server);
    replica.wait_until_online(&mut connection);
    run_all(&mut connection, &["SET first 1"]);
    replica.expect(&["SELECT 0", "SET first 1"]);
    for (line, changes) in steps {
        run_all(&mut connection, &[line]);
        let first = replica.read_change();
        if first != *line {
            assert!(!is_valkey, "{first}");
            assert_eq!(first, changes[0]);
            replica.expect(&changes[1..]);
        }
    }
}

#[test]
fn a_database_is_selected_only_when_it_changes() {
    let server = start_server();
    let mut connection = server.connect("");
    let (mut replica, _) = Replica::copy(&server);
    replica.wait_until_online(&mut connection);
    let lines = ["SET a 1", "SET b 2", "SELECT 2", "SET c 3", "SET d 4"];
    run_all(&mut connection, &lines);
    run_all(&mut connection, &["SELECT 0", "SET e 5"]);
    replica.expect(&["SELECT 0", "SET a 1", "SET b 2"]);
    replica.expect(&["SELECT 2", "SET c 3", "SET d 4", "SELECT 0", "SET e 5"]);
}

#[test]
fn a_transaction_is_in_multi_and_exec() {
    let server = start_server();
    let mut connection = server.connect("");
    let (mut replica, _) = Replica::copy(&server);
    replica.wait_until_online(&mut connection);
    let lines = ["MULTI", "RPUSH l a", "DEL none", "SET s 1", "EXEC"];
    let parts = lines.map(|line| request(&line.split(' ').map(str::as_bytes).collect::<Vec<_>>()));
    connection.send(&parts.concat());
    let queued = "+QUEUED\r\n".repeat(3);
    connection.expect_reply(format!("+OK\r\n{queued}*3\r\n:1\r\n:0\r\n+OK\r\n").as_bytes());
    run_all(&mut connection, &["SET after 1"]);
    let mut changes = Vec::new();
    while changes.last().is_none_or(|change| change != "SET after 1") {
        changes.push(replica.read_change());
    }
    let place = |name: &str| changes.iter().position(|change| change.starts_with(name));
    // Valkey selects the database inside the transaction.
    assert_eq!(
        place("SELECT 0").max(place("MULTI")),
        Some(1),
        "{changes:?}"
    );
    assert_eq!(place("EXEC"), Some(changes.len() - 2), "{changes:?}");
}

#[test]
fn simple_types() {
    expect_changes(&[
        ("MSET a 1", &["SET a 1"]),
        ("INCR a", &["SET a 2"]),
        (
            "SET a 1 PXAT 99999999999999",
            &["SET a 1 PXAT 99999999999999"],
        ),
        ("DEL a", &["DEL a"]),
        (
            "RPUSH l a b",
            &["RESTORE l 0 \\x01\\x02\\x01a\\x01b\\x0b\\x00[w-\\r(\\x9c\\xf3\\xcc REPLACE ABSTTL"],
        ),
        ("LPOP l", &["LPOP l"]),
        (
            "SADD s a",
            &["RESTORE s 0 \\x02\\x01\\x01a\\x0b\\x00\\x0bIT\\r\\xb9M\\xf3\\xe4 REPLACE ABSTTL"],
        ),
        ("PUBLISH channel text", &["PUBLISH channel text"]),
        ("SWAPDB 0 1", &["SWAPDB 0 1"]),
        ("FLUSHALL", &["FLUSHALL"]),
    ]);
}

#[test]
fn groups_of_streams() {
    let server = start_server();
    let mut connection = server.connect("");
    let lines = ["XADD s 1-1 f v", "XADD s 2-1 f w", "XGROUP CREATE s g 0"];
    run_all(&mut connection, &lines);
    let (mut replica, _) = Replica::copy(&server);
    replica.wait_until_online(&mut connection);
    run_all(
        &mut connection,
        &["XREADGROUP GROUP g a STREAMS s >", "XACK s g 1-1"],
    );
    run_all(&mut connection, &["XCLAIM s g b 0 2-1 TIME 5 RETRYCOUNT 7"]);
    run_all(&mut connection, &["XCLAIM s g b 0 2-1 TIME 6 RETRYCOUNT 8"]);
    // A server can select the database before the transaction and claim all entries at once.
    if replica.read_change() == "MULTI" {
        replica.expect(&["SELECT 0"]);
        for id in ["1-1", "2-1"] {
            let claim = replica.read_change();
            assert!(
                claim.starts_with(&format!("XCLAIM s g a 0 {id} TIME ")),
                "{claim}"
            );
            let end = format!(" RETRYCOUNT 1 FORCE JUSTID LASTID {id}");
            assert!(claim.ends_with(&end), "{claim}");
        }
        replica.expect(&["XGROUP SETID s g 2-1 ENTRIESREAD 2", "EXEC", "XACK s g 1-1"]);
        for start in ["TIME 5 RETRYCOUNT 7", "TIME 6 RETRYCOUNT 8"] {
            let claim = format!("XCLAIM s g b 0 2-1 {start} FORCE JUSTID LASTID 2-1");
            replica.expect(&[&claim]);
        }
        return;
    }
    replica.expect(&["MULTI", "XGROUP CREATECONSUMER s g a"]);
    let claim = replica.read_change();
    assert!(claim.starts_with("XCLAIM s g a 0 1-1 "), "{claim}");
    assert!(claim.ends_with(" RETRYCOUNT 1 FORCE JUSTID"), "{claim}");
    replica.expect(&["XGROUP SETID s g 2-1 ENTRIESREAD 2", "EXEC", "XACK s g 1-1"]);
    for (time, count) in [(5, 7), (6, 8)] {
        let claim = format!("XCLAIM s g b 0 2-1 TIME {time} RETRYCOUNT {count} FORCE JUSTID");
        replica.expect(&["MULTI", "XGROUP CREATECONSUMER s g b", &claim]);
        replica.expect(&["XGROUP SETID s g 2-1 ENTRIESREAD 2", "EXEC"]);
    }
}

#[test]
fn functions() {
    let server = start_server();
    let mut connection = server.connect("");
    let is_valkey = is_valkey(&mut connection);
    let (mut replica, _) = Replica::copy(&server);
    replica.wait_until_online(&mut connection);
    let text = b"#!lua name=lib\nredis.register_function('f', function() return 1 end)";
    connection.send(&request(&[b"FUNCTION", b"LOAD", text]));
    connection.expect_reply(&bulk(b"lib"));
    run_all(&mut connection, &["FUNCTION DELETE lib"]);
    let load = format!("FUNCTION LOAD {}", text.escape_ascii());
    if is_valkey {
        replica.expect(&["SELECT 0", &load, "FUNCTION DELETE lib"]);
        return;
    }
    replica.expect(&["MULTI", "FUNCTION FLUSH", &load, "EXEC", "FUNCTION FLUSH"]);
}

#[test]
fn hashes_with_paths_are_removed() {
    if is_valkey(&mut start_server().connect("")) {
        return;
    }
    expect_changes(&[
        ("PHSET p a/b FIELDS 1 f 1", &["DEL p"]),
        ("COPY p q", &["DEL q"]),
    ]);
}

#[test]
fn a_known_offset_goes_on() {
    let server = start_server();
    let mut connection = server.connect("");
    let (mut first, _) = Replica::copy(&server);
    first.wait_until_online(&mut connection);
    run_all(&mut connection, &["SET a 1"]);
    first.expect(&["SELECT 0", "SET a 1"]);
    let middle = first.offset;
    run_all(&mut connection, &["SET b 2"]);
    first.expect(&["SET b 2"]);
    for (options, line) in [
        ("capa eof capa psync2", format!("+CONTINUE {}", first.id)),
        ("capa eof", "+CONTINUE".into()),
    ] {
        let mut again = Replica::connect(&server, options);
        again.ask(&format!("PSYNC {} {}", first.id, middle + 1), &line);
        again.offset = middle;
        again.expect(&["SET b 2"]);
        assert_eq!(again.offset, first.offset);
    }
}

#[test]
fn other_offsets_and_ids_start_again() {
    let server = start_server();
    let mut connection = server.connect("");
    let (mut first, _) = Replica::copy(&server);
    first.wait_until_online(&mut connection);
    run_all(&mut connection, &["SET a 1"]);
    first.expect(&["SELECT 0", "SET a 1"]);
    let id = first.id.clone();
    let next = first.offset + 1;
    for (id, next) in [
        (&*id, (next + 1_000_000).to_string()),
        (OTHER_ID, next.to_string()),
        (&*id, "-1".into()),
    ] {
        let mut other = Replica::connect(&server, "capa eof capa psync2");
        other.send(&format!("PSYNC {id} {next}"));
        let line = other.read_line();
        assert!(
            line.starts_with(&format!("+FULLRESYNC {} ", first.id)),
            "{line}"
        );
    }
}

#[test]
fn an_offset_that_is_no_longer_kept_starts_again() {
    let server = start_server();
    let mut connection = server.connect("");
    let (mut first, _) = Replica::copy(&server);
    first.wait_until_online(&mut connection);
    run_all(&mut connection, &["SET a 1"]);
    first.expect(&["SELECT 0", "SET a 1"]);
    let text = vec![b'x'; LARGE];
    for _ in 0..12 {
        connection.send(&request(&[b"SET", b"large", &text]));
        connection.expect_reply(OK);
        first.read_change();
    }
    let mut other = Replica::connect(&server, "capa eof capa psync2");
    other.send(&format!("PSYNC {} {}", first.id, first.offset - 11 * LARGE));
    let line = other.read_line();
    assert!(line.starts_with("+FULLRESYNC "), "{line}");
}

#[test]
fn two_replicas_have_the_same_offsets() {
    let server = start_server();
    let mut connection = server.connect("");
    let (mut first, _) = Replica::copy(&server);
    first.wait_until_online(&mut connection);
    run_all(&mut connection, &["SET a 1"]);
    let (mut second, _) = Replica::copy(&server);
    wait_until(|| {
        let text = ask_text(&mut connection, "INFO replication");
        text.matches("state=online").count() == 2
    });
    second.wait_until_online(&mut connection);
    assert_eq!(first.id, second.id);
    run_all(&mut connection, &["SELECT 1", "SET b 2", "SET last 1"]);
    for replica in [&mut first, &mut second] {
        while replica.read_change() != "SET last 1" {}
    }
    assert_eq!(first.offset, second.offset);
}

#[test]
fn changes_during_the_copy() {
    let server = start_server();
    let mut connection = server.connect("");
    let text = vec![b'x'; LARGE];
    for number in 0..40 {
        let key = format!("large:{number}");
        connection.send(&request(&[b"SET", key.as_bytes(), &text]));
        connection.expect_reply(OK);
    }
    for options in ["capa eof capa psync2", "capa psync2"] {
        run_all(&mut connection, &["DEL counter"]);
        let mut replica = Replica::connect(&server, options);
        replica.start_copy();
        for number in 0..300 {
            let line = format!("MSET counter {number} other:{number} 1");
            run_all(&mut connection, &[&line, "INCR counted", "RPUSH list a"]);
        }
        let file = replica.read_file();
        replica.confirm();
        replica.wait_until_online(&mut connection);
        run_all(&mut connection, &["SET last 1"]);
        let whole = file.len();
        assert!(whole > 40 * LARGE || is_valkey(&mut connection), "{whole}");
        while replica.read_change() != "SET last 1" {}
        let middle = replica.offset;
        run_all(&mut connection, &["SET more 1"]);
        replica.expect(&["SET more 1"]);
        let mut again = Replica::connect(&server, "capa eof capa psync2");
        let line = format!("+CONTINUE {}", replica.id);
        again.ask(&format!("PSYNC {} {}", replica.id, middle + 1), &line);
        again.expect(&["SET more 1"]);
    }
}

#[test]
fn a_replica_that_reads_too_slowly_is_dropped() {
    let server = start_server();
    let mut connection = server.connect("");
    if is_valkey(&mut connection) {
        return;
    }
    let (mut replica, _) = Replica::copy(&server);
    replica.wait_until_online(&mut connection);
    let text = vec![b'x'; LARGE];
    let mut is_kept_after_write = || {
        connection.send(&request(&[b"SET", b"large", &text]));
        connection.expect_reply(OK);
        let text = ask_text(&mut connection, "INFO replication");
        text.contains("connected_slaves:1")
    };
    assert!((0..200).all(|_| is_kept_after_write()), "dropped too early");
    wait_until(|| !is_kept_after_write());
    replica.read_to_end();
}

#[test]
fn info_and_role_show_the_replica() {
    let server = start_server();
    let mut connection = server.connect("");
    for options in ["ip-address 127.0.0.9 capa eof", "capa eof"] {
        let mut replica = Replica::connect(&server, options);
        replica.start_copy();
        let host = ["127.0.0.1", "127.0.0.9"][usize::from(options.starts_with("ip"))];
        let place = format!("slave0:ip={host},port=7777,state=");
        let text = ask_text(&mut connection, "INFO replication");
        assert!(
            text.contains("role:master\r\nconnected_slaves:1\r\n"),
            "{text}"
        );
        assert!(text.contains(&place), "{text}");
        replica.read_file();
        replica.confirm();
        replica.wait_until_online(&mut connection);
        run_all(&mut connection, &["SET a 1"]);
        while replica.read_change() != "SET a 1" {}
        replica.confirm();
        let offset = format!("offset={},", replica.offset);
        wait_until(|| ask_text(&mut connection, "INFO replication").contains(&offset));
        connection.send(&request(&[b"ROLE"]));
        let mut role = Vec::new();
        let end = [bulk(b"7777"), bulk(replica.offset.to_string().as_bytes())].concat();
        while !role.ends_with(&end) {
            role.extend(connection.receive_exactly(1));
        }
        let host = bulk(host.as_bytes());
        assert!(role.windows(host.len()).any(|part| part == host));
        drop(replica);
        wait_until(|| {
            let text = ask_text(&mut connection, "INFO replication");
            text.contains("connected_slaves:0")
        });
    }
}

#[test]
fn replconf_with_wrong_words() {
    let server = start_server();
    let mut connection = server.connect("");
    for (line, start) in [
        (
            "REPLCONF",
            ["-ERR ", "+OK"][usize::from(is_valkey(&mut connection))],
        ),
        ("REPLCONF capa", "-ERR syntax error"),
        ("REPLCONF capa eof capa", "-ERR syntax error"),
        ("REPLCONF nothing 1", "-ERR Unrecognized REPLCONF option"),
        ("REPLCONF capa unknown", "+OK"),
        (
            "PSYNC ? none",
            "-ERR value is not an integer or out of range",
        ),
        ("PSYNC ?", "-ERR "),
    ] {
        let mut replica = Replica::connect(&server, "capa eof");
        replica.send(line);
        let reply = replica.read_line();
        assert!(reply.starts_with(start), "{line}: {reply}");
    }
    run(&mut connection, "REPLCONF ACK 1", b"");
    run(&mut connection, "PING", b"+PONG\r\n");
}

#[test]
fn a_wrong_offset_in_ack_ends_the_link() {
    let server = start_server();
    let mut connection = server.connect("");
    if is_valkey(&mut connection) {
        return;
    }
    let (mut replica, _) = Replica::copy(&server);
    replica.send("PING");
    replica.send("REPLCONF ACK none");
    wait_until(|| ask_text(&mut connection, "INFO replication").contains("connected_slaves:0"));
}

#[test]
fn psync_inside_multi() {
    let server = start_server();
    let mut replica = Replica::connect(&server, "capa eof");
    replica.ask("MULTI", "+OK");
    replica.send("PSYNC ? -1");
    let line = replica.read_line();
    assert!(line.starts_with("-ERR "), "{line}");
    replica.send("EXEC");
    let line = replica.read_line();
    assert!(line.starts_with("-EXECABORT "), "{line}");
}

#[test]
fn a_replica_without_a_copy_gives_no_copy() {
    let server = start_server();
    let mut connection = server.connect("");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    run(&mut connection, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
    let mut replica = Replica::connect(&server, "capa eof");
    replica.send("PSYNC ? -1");
    let line = replica.read_line();
    assert!(line.starts_with("-NOMASTERLINK "), "{line}");
}

#[test]
fn a_change_of_all_keys_during_the_copy_ends_the_link() {
    let server = start_server();
    let mut connection = server.connect("");
    if is_valkey(&mut connection) {
        return;
    }
    let text = vec![b'x'; LARGE];
    for number in 0..40 {
        let key = format!("large:{number}");
        connection.send(&request(&[b"SET", key.as_bytes(), &text]));
        connection.expect_reply(OK);
    }
    let mut replica = Replica::connect(&server, "capa eof capa psync2");
    replica.start_copy();
    let head = replica.read_line();
    let mark = head.strip_prefix("$EOF:").unwrap().as_bytes();
    let mut start = vec![0; 2 * LARGE];
    replica.stream.read_exact(&mut start).unwrap();
    run_all(&mut connection, &["FLUSHALL", "SET after 1"]);
    let mut rest = Vec::new();
    while !rest.ends_with(mark) {
        let count = replica.stream.read_until(mark[39], &mut rest);
        if count.unwrap_or(0) == 0 {
            return;
        }
    }
    replica.confirm();
    while replica.read_change() != "FLUSHALL" {}
    replica.expect(&["SET after 1"]);
}

#[test]
fn a_message_during_the_copy_comes_after_it() {
    let server = start_server();
    let mut connection = server.connect("");
    if is_valkey(&mut connection) {
        return;
    }
    let text = vec![b'x'; LARGE];
    for number in 0..40 {
        let key = format!("large:{number}");
        connection.send(&request(&[b"SET", key.as_bytes(), &text]));
        connection.expect_reply(OK);
    }
    let mut replica = Replica::connect(&server, "capa eof capa psync2");
    replica.start_copy();
    let head = replica.read_line();
    let mark = head.strip_prefix("$EOF:").unwrap().as_bytes();
    let mut start = vec![0; 2 * LARGE];
    replica.stream.read_exact(&mut start).unwrap();
    run_all(&mut connection, &["PUBLISH news one"]);
    let mut rest = Vec::new();
    while !rest.ends_with(mark) {
        let count = replica.stream.read_until(mark[39], &mut rest).unwrap();
        assert!(count > 0, "closed");
    }
    replica.confirm();
    while replica.read_change() != "PUBLISH news one" {}
}

#[test]
fn a_replica_of_valkey_cannot_take_over_by_failover() {
    let server = start_server();
    let mut connection = server.connect("");
    if is_valkey(&mut connection) {
        return;
    }
    let (mut replica, _) = Replica::copy(&server);
    replica.wait_until_online(&mut connection);
    let reply = b"-ERR FAILOVER requires connected replicas.\r\n";
    run(&mut connection, "FAILOVER", reply);
}

#[test]
fn a_ping_comes_without_changes_and_counts_in_the_offset() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "CONFIG SET repl-ping-replica-period 1", OK);
    let (mut first, _) = Replica::copy(&server);
    first.wait_until_online(&mut connection);
    let ping = request(&[b"PING"]);
    let mut bytes = vec![0; ping.len()];
    first.stream.read_exact(&mut bytes).unwrap();
    assert!(
        bytes.eq_ignore_ascii_case(&ping),
        "{}",
        bytes.escape_ascii()
    );
    let next = first.offset + ping.len() + 1;
    let mut again = Replica::connect(&server, "capa eof capa psync2");
    let line = format!("+CONTINUE {}", first.id);
    again.ask(&format!("PSYNC {} {next}", first.id), &line);
}
