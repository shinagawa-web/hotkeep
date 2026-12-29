use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, OwnServer, array, bulk, count_present, expect_list, request, run, set,
    set_many, start_server_with,
};

const PATIENCE: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);
const READ_ONLY: &[u8] = b"-READONLY You can't write against a read only replica.\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const QUICK: &[&str] = &[
    "--repl-diskless-sync-delay",
    "0",
    "--repl-diskless-load",
    "swapdb",
    "--dual-channel-replication-enabled",
    "yes",
];

struct Pair {
    primary: OwnServer,
    replica: OwnServer,
    writer: Connection,
    reader: Connection,
}

fn start() -> OwnServer {
    start_server_with(QUICK, &[])
}

fn start_with_password(password: &str) -> OwnServer {
    start_server_with(QUICK, &[("PASSWORD", password)])
}

fn give_primary_password(replica: &mut Connection, password: &str) {
    run(replica, &format!("CONFIG SET primaryauth {password}"), OK);
}

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn receive(connection: &mut Connection) -> Vec<u8> {
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let size = str::from_utf8(&reply[1..reply.len() - 2])
        .unwrap()
        .parse::<usize>();
    match (reply[0], size) {
        (b'$', Ok(size)) => reply.extend(connection.receive_exactly(size + 2)),
        (b'*', Ok(size)) => {
            for _ in 0..size {
                reply.extend(receive(connection));
            }
        }
        _ => {}
    }
    reply
}

fn answer(connection: &mut Connection, line: &str) -> Vec<u8> {
    send(connection, line);
    if !line.starts_with("SMEMBERS ") {
        return receive(connection);
    }
    let mut start = Vec::new();
    while !start.ends_with(b"\r\n") {
        start.extend(connection.receive_exactly(1));
    }
    let size = str::from_utf8(&start[1..start.len() - 2]).unwrap();
    let mut members: Vec<_> = (0..size.parse().unwrap())
        .map(|_| receive(connection))
        .collect();
    members.sort();
    [start, members.concat()].concat()
}

fn wait_for(connection: &mut Connection, line: &str, reply: &[u8]) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let received = answer(connection, line);
        if received == reply {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{line}: expected \"{}\", received \"{}\"",
            reply.escape_ascii(),
            received.escape_ascii()
        );
        sleep(PAUSE);
    }
}

fn field(connection: &mut Connection, name: &str) -> String {
    let reply = String::from_utf8(answer(connection, "INFO replication")).unwrap();
    let mut fields = reply.lines().filter_map(|line| line.split_once(':'));
    let found = fields.find(|(field, _)| *field == name);
    found
        .unwrap_or_else(|| panic!("no {name} in {reply}"))
        .1
        .into()
}

fn wait_for_field(connection: &mut Connection, name: &str, value: &str) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let received = field(connection, name);
        if received == value {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{name}: expected {value}, received {received}"
        );
        sleep(PAUSE);
    }
}

fn wait_until_same(primary: &mut Connection, replica: &mut Connection, lines: &[&str]) {
    for line in lines {
        let expected = answer(primary, line);
        assert!(
            ![MISSING, b"*0\r\n", b":0\r\n", b":-2\r\n"].contains(&expected.as_slice())
                && expected[0] != b'-',
            "{line}: the primary has nothing: \"{}\"",
            expected.escape_ascii()
        );
        wait_for(replica, line, &expected);
    }
}

fn follow(replica: &mut Connection, primary: &OwnServer) {
    let line = format!("REPLICAOF 127.0.0.1 {}", primary.port());
    run(replica, &line, OK);
}

fn wait_until_changes_arrive(primary: &mut Connection, replica: &mut Connection) {
    wait_for_field(replica, "master_link_status", "up");
    run(primary, "SET started yes", OK);
    wait_for(replica, "GET started", &bulk(b"yes"));
    run(primary, "DEL started", b":1\r\n");
    wait_for(replica, "GET started", MISSING);
}

fn start_pair() -> Pair {
    let [primary, replica] = [start(), start()];
    let mut writer = primary.connect("primary: ");
    let mut reader = replica.connect("replica: ");
    follow(&mut reader, &primary);
    wait_until_changes_arrive(&mut writer, &mut reader);
    Pair {
        primary,
        replica,
        writer,
        reader,
    }
}

impl Pair {
    fn write(&mut self, lines: &[&str]) {
        for line in lines {
            let reply = answer(&mut self.writer, line);
            assert!(
                reply[0] != b'-',
                "{line} was answered \"{}\"",
                reply.escape_ascii()
            );
        }
    }

    fn wait_until_same(&mut self, lines: &[&str]) {
        wait_until_same(&mut self.writer, &mut self.reader, lines);
    }
}

#[test]
fn a_replica_gets_every_type_that_was_there_before() {
    let [primary, replica] = [start(), start()];
    let mut writer = primary.connect("primary: ");
    let mut reader = replica.connect("replica: ");
    for line in [
        "SET string value",
        "SET number 12",
        "SETBIT bits 100 1",
        "RPUSH list a b a",
        "SADD set a b c",
        "SADD numbers 3 1 2",
        "HSET hash one 1 two 2",
        "ZADD sorted 1.5 a -inf b 3 c",
        "PFADD count a b c",
        "GEOADD places 13.361389 38.115556 Palermo",
        "SET leaving 1 EX 1000",
        "HSET fields one 1 two 2",
        "HEXPIRE fields 1000 FIELDS 1 one",
    ] {
        assert!(answer(&mut writer, line)[0] != b'-', "{line}");
    }
    run(&mut reader, "SET own value", OK);
    follow(&mut reader, &primary);
    wait_for_field(&mut reader, "master_link_status", "up");
    run(&mut reader, "GET own", MISSING);
    wait_until_same(
        &mut writer,
        &mut reader,
        &[
            "DBSIZE",
            "GET string",
            "GET number",
            "GET bits",
            "LRANGE list 0 -1",
            "SMEMBERS set",
            "SMEMBERS numbers",
            "HMGET hash one two",
            "ZRANGE sorted 0 -1 WITHSCORES",
            "PFCOUNT count",
            "GEOPOS places Palermo",
            "PEXPIRETIME leaving",
            "HMGET fields one two",
            "HPEXPIRETIME fields FIELDS 2 one two",
        ],
    );
}

#[test]
fn a_replica_gets_many_keys() {
    let [primary, replica] = [start(), start()];
    let mut writer = primary.connect("primary: ");
    let mut reader = replica.connect("replica: ");
    set_many(&mut writer, "key", 0..20_000, 10);
    follow(&mut reader, &primary);
    wait_for_field(&mut reader, "master_link_status", "up");
    run(&mut reader, "DBSIZE", b":20000\r\n");
    assert_eq!(count_present(&mut reader, "key", 0..20_000), 20_000);
    run(&mut reader, "GET key:19999", &bulk(b"vvvvvvvvvv"));
}

#[test]
fn a_replica_gets_what_is_written_during_the_first_copy() {
    let [primary, replica] = [start(), start()];
    let mut writer = primary.connect("primary: ");
    let mut reader = replica.connect("replica: ");
    set_many(&mut writer, "key", 0..20_000, 10);
    let done = AtomicBool::new(false);
    scope(|scope| {
        let writing = scope.spawn(|| {
            let mut other = primary.connect("other: ");
            let mut number = 0;
            while !done.load(Ordering::Relaxed) && number < 20_000 {
                number += 1;
                run(
                    &mut other,
                    "INCR counter",
                    format!(":{number}\r\n").as_bytes(),
                );
                run(&mut other, &format!("SET new:{number} value"), OK);
                run(&mut other, &format!("SET key:{number} changed"), OK);
            }
            number
        });
        wait_for(&mut writer, "EXISTS new:1", b":1\r\n");
        follow(&mut reader, &primary);
        wait_for_field(&mut reader, "master_link_status", "up");
        done.store(true, Ordering::Relaxed);
        let written = writing.join().unwrap();
        wait_for(
            &mut reader,
            "GET counter",
            &bulk(written.to_string().as_bytes()),
        );
        wait_until_same(&mut writer, &mut reader, &["DBSIZE"]);
        assert_eq!(count_present(&mut reader, "new", 1..written + 1), written);
        let last = format!("GET key:{written}");
        wait_for(&mut reader, &last, &bulk(b"changed"));
    });
}

#[test]
fn a_replica_gets_changes_of_every_type() {
    let mut pair = start_pair();
    pair.write(&[
        "SET string one",
        "APPEND string two",
        "SETRANGE string 1 X",
        "MSET first 1 second 2",
        "INCRBY first 41",
        "SETBIT bits 7 1",
        "RPUSH list a b c d",
        "LPOP list",
        "LSET list 0 changed",
        "LMOVE list moved LEFT RIGHT",
        "SADD set a b c",
        "SREM set a",
        "SADD other c d",
        "SUNIONSTORE union set other",
        "HSET hash one 1 two 2",
        "HINCRBY hash one 5",
        "HDEL hash two",
        "ZADD sorted 1 a 2 b 3 c",
        "ZINCRBY sorted 5 a",
        "ZPOPMIN sorted",
        "PFADD count a b c",
        "GEOADD places 13.361389 38.115556 Palermo",
    ]);
    pair.wait_until_same(&[
        "GET string",
        "MGET first second",
        "GET bits",
        "LRANGE list 0 -1",
        "LRANGE moved 0 -1",
        "SMEMBERS set",
        "SMEMBERS union",
        "HMGET hash one two",
        "ZRANGE sorted 0 -1 WITHSCORES",
        "PFCOUNT count",
        "GEOPOS places Palermo",
        "DBSIZE",
    ]);
}

#[test]
fn a_replica_loses_deleted_and_renamed_keys() {
    let mut pair = start_pair();
    pair.write(&[
        "MSET a 1 b 2 c 3 d 4",
        "DEL a",
        "RENAME b renamed",
        "UNLINK c",
        "COPY d copy",
    ]);
    pair.wait_until_same(&["GET renamed", "GET copy", "DBSIZE"]);
    let kept = [bulk(b"4"), bulk(b"2")].concat();
    let reply = [b"*5\r\n", &MISSING.repeat(3)[..], &kept].concat();
    wait_for(&mut pair.reader, "MGET a b c d renamed", &reply);
    pair.write(&["FLUSHALL"]);
    wait_for(&mut pair.reader, "DBSIZE", b":0\r\n");
    pair.write(&["SET after 1"]);
    pair.wait_until_same(&["GET after", "DBSIZE"]);
}

#[test]
fn random_members_and_fractions_are_the_same_on_the_replica() {
    let mut pair = start_pair();
    let members: Vec<_> = (0..200).map(|number| format!("member{number}")).collect();
    let add = format!("SADD set {}", members.join(" "));
    pair.write(&[&add, "SPOP set", "SPOP set 100"]);
    for _ in 0..10 {
        pair.write(&["INCRBYFLOAT sum 0.1", "HINCRBYFLOAT hash sum 0.7"]);
    }
    pair.wait_until_same(&["SCARD set", "SMEMBERS set", "GET sum", "HGET hash sum"]);
    run(&mut pair.reader, "SCARD set", b":99\r\n");
}

#[test]
fn expiries_end_at_the_same_time_on_the_replica() {
    let mut pair = start_pair();
    pair.write(&[
        "SET a 1 EX 1000",
        "SETEX b 1000 1",
        "MSET c 1 d 1 e 1",
        "EXPIRE c 1000",
        "PEXPIRE d 1000000",
        "GETEX e EX 1000",
        "SET kept 1 EX 1000",
        "PERSIST kept",
        "HSET hash one 1 two 2 three 3",
        "HEXPIRE hash 1000 FIELDS 1 one",
        "HPEXPIRE hash 1000000 FIELDS 1 two",
    ]);
    pair.wait_until_same(&[
        "PEXPIRETIME a",
        "PEXPIRETIME b",
        "PEXPIRETIME c",
        "PEXPIRETIME d",
        "PEXPIRETIME e",
        "PEXPIRETIME kept",
        "HPEXPIRETIME hash FIELDS 3 one two three",
    ]);
}

#[test]
fn expired_keys_and_fields_go_away_on_the_replica() {
    let mut pair = start_pair();
    pair.write(&[
        "SET kept 1",
        "SET key 1 PX 100",
        "HSET hash short 1 long 2",
        "HPEXPIRE hash 100 FIELDS 1 short",
        "HSET whole field 1",
        "HPEXPIRE whole 100 FIELDS 1 field",
    ]);
    wait_for(&mut pair.reader, "HLEN hash", b":1\r\n");
    wait_for(&mut pair.reader, "GET key", MISSING);
    wait_for(&mut pair.reader, "HGET hash short", MISSING);
    wait_for(&mut pair.reader, "HGET whole field", MISSING);
    wait_for(&mut pair.reader, "DBSIZE", b":2\r\n");
    run(&mut pair.reader, "HGET hash long", &bulk(b"2"));
}

#[test]
fn a_transaction_arrives_as_a_whole() {
    let mut pair = start_pair();
    let commands = ["MULTI", "INCR one", "RPUSH list x", "INCR two", "EXEC"];
    let lines: Vec<_> = commands
        .iter()
        .map(|line| request(&line.split(' ').map(str::as_bytes).collect::<Vec<_>>()))
        .collect();
    pair.writer.send(&lines.concat().repeat(500));
    let deadline = Instant::now() + PATIENCE;
    loop {
        let reply = answer(&mut pair.reader, "MGET one two");
        let values = &reply[4..];
        let (one, two) = values.split_at(values.len() / 2);
        assert_eq!(
            one.escape_ascii().to_string(),
            two.escape_ascii().to_string()
        );
        if one == bulk(b"500") {
            break;
        }
        assert!(Instant::now() < deadline, "the changes did not arrive");
    }
    run(&mut pair.reader, "LLEN list", b":500\r\n");
}

#[test]
fn blocking_commands_that_were_served_arrive() {
    let mut pair = start_pair();
    let lines = [
        "BLPOP list 5",
        "BLMOVE from to LEFT RIGHT 5",
        "BZPOPMIN sorted 5",
    ];
    let mut waiting = lines.map(|line| {
        let mut connection = pair.primary.connect(line);
        send(&mut connection, line);
        connection
    });
    pair.write(&["RPUSH list a b", "RPUSH from c", "ZADD sorted 1 d 2 e"]);
    waiting[0].expect_reply(&array(&["list", "a"]));
    waiting[1].expect_reply(&bulk(b"c"));
    waiting[2].expect_reply(&array(&["sorted", "d", "1"]));
    wait_for(&mut pair.reader, "LRANGE list 0 -1", &array(&["b"]));
    wait_for(&mut pair.reader, "LRANGE to 0 -1", &array(&["c"]));
    wait_for(&mut pair.reader, "EXISTS from", b":0\r\n");
    wait_for(&mut pair.reader, "ZRANGE sorted 0 -1", &array(&["e"]));
}

#[test]
fn other_databases_arrive() {
    let mut pair = start_pair();
    pair.write(&[
        "SET key zero",
        "SET moving 1",
        "MOVE moving 2",
        "SELECT 1",
        "SET key one",
        "SWAPDB 0 1",
        "SELECT 3",
        "SET key three",
        "FLUSHDB",
        "SET after 1",
    ]);
    for (database, line, reply) in [
        (3, "GET after", bulk(b"1")),
        (3, "DBSIZE", b":1\r\n".to_vec()),
        (0, "GET key", bulk(b"one")),
        (1, "GET key", bulk(b"zero")),
        (1, "DBSIZE", b":1\r\n".to_vec()),
        (2, "GET moving", bulk(b"1")),
    ] {
        run(&mut pair.reader, &format!("SELECT {database}"), OK);
        wait_for(&mut pair.reader, line, &reply);
    }
}

#[test]
fn a_replica_refuses_writes_and_answers_reads() {
    let mut pair = start_pair();
    pair.write(&["SET key value", "RPUSH list a"]);
    pair.wait_until_same(&["GET key", "LRANGE list 0 -1"]);
    for line in [
        "SET key other",
        "DEL missing",
        "INCR number",
        "LPOP list",
        "BLPOP list 1",
        "EXPIRE key 10",
        "GETEX key",
        "SWAPDB 0 1",
        "FLUSHALL",
    ] {
        run(&mut pair.reader, line, READ_ONLY);
    }
    for (line, reply) in [
        ("MULTI", OK),
        ("SET key other", READ_ONLY),
        ("EXEC", ABORTED),
        ("MULTI", OK),
        ("GET key", QUEUED),
        ("EXEC", b"*1\r\n$5\r\nvalue\r\n"),
        ("EXISTS key", b":1\r\n"),
        ("DBSIZE", b":2\r\n"),
    ] {
        run(&mut pair.reader, line, reply);
    }
    expect_list(&mut pair.reader, b"list", &["a"]);
}

#[test]
fn role_and_info_tell_who_follows_whom() {
    let single = start();
    let mut connection = single.connect("single: ");
    run(
        &mut connection,
        "ROLE",
        b"*3\r\n$6\r\nmaster\r\n:0\r\n*0\r\n",
    );
    assert_eq!(field(&mut connection, "role"), "master");
    assert_eq!(field(&mut connection, "connected_slaves"), "0");

    let mut pair = start_pair();
    let port = pair.primary.port().to_string();
    assert_eq!(field(&mut pair.writer, "role"), "master");
    assert_eq!(field(&mut pair.writer, "connected_slaves"), "1");
    assert_eq!(field(&mut pair.reader, "role"), "slave");
    assert_eq!(field(&mut pair.reader, "master_host"), "127.0.0.1");
    assert_eq!(field(&mut pair.reader, "master_port"), port);
    assert_eq!(field(&mut pair.reader, "connected_slaves"), "0");
    let name = field(&mut pair.writer, "master_replid");
    assert_eq!(name.len(), 40);
    assert!(name.bytes().all(|byte| byte.is_ascii_alphanumeric()));
    assert_eq!(field(&mut pair.reader, "master_replid"), name);

    let role = String::from_utf8(answer(&mut pair.reader, "ROLE")).unwrap();
    let start = format!("*5\r\n$5\r\nslave\r\n$9\r\n127.0.0.1\r\n:{port}\r\n$9\r\nconnected\r\n:");
    assert!(role.starts_with(&start), "{role:?}");
    let role = String::from_utf8(answer(&mut pair.writer, "ROLE")).unwrap();
    assert!(role.starts_with("*3\r\n$6\r\nmaster\r\n:"), "{role:?}");
    let port = pair.replica.port().to_string();
    let end = format!(
        "\r\n*1\r\n*3\r\n$9\r\n127.0.0.1\r\n${}\r\n{port}\r\n$",
        port.len()
    );
    assert!(role.contains(&end), "{role:?}");
}

#[test]
fn wait_counts_replicas_that_have_the_changes() {
    let single = start();
    let mut connection = single.connect("single: ");
    set(&mut connection, b"key", b"value");
    run(&mut connection, "WAIT 0 0", b":0\r\n");
    run(&mut connection, "WAIT 1 50", b":0\r\n");

    let mut pair = start_pair();
    pair.write(&["SET key value"]);
    run(&mut pair.writer, "WAIT 1 5000", b":1\r\n");
    run(&mut pair.reader, "GET key", &bulk(b"value"));
    run(&mut pair.writer, "WAIT 2 50", b":1\r\n");
    let error = answer(&mut pair.reader, "WAIT 0 0");
    assert!(error.starts_with(b"-ERR WAIT cannot be used with replica instances"));
}

#[test]
fn a_paused_replica_catches_up() {
    let mut pair = start_pair();
    pair.replica.pause();
    set_many(&mut pair.writer, "key", 0..2_000, 100);
    run(&mut pair.writer, "WAIT 1 50", b":0\r\n");
    pair.replica.go_on();
    run(&mut pair.writer, "WAIT 1 5000", b":1\r\n");
    run(&mut pair.reader, "DBSIZE", b":2000\r\n");
}

#[test]
fn a_replica_started_again_catches_up() {
    let mut pair = start_pair();
    pair.write(&["SET before 1"]);
    pair.replica.kill();
    wait_for_field(&mut pair.writer, "connected_slaves", "0");
    pair.write(&["SET between 2"]);
    pair.replica.start_again();
    pair.reader = pair.replica.connect("replica again: ");
    follow(&mut pair.reader, &pair.primary);
    pair.wait_until_same(&["GET before", "GET between"]);
    pair.write(&["SET after 3"]);
    pair.wait_until_same(&["GET after", "DBSIZE"]);
}

#[test]
fn a_primary_that_comes_back_empty_empties_the_replica() {
    let mut pair = start_pair();
    pair.write(&["SET key value"]);
    pair.wait_until_same(&["GET key"]);
    pair.primary.kill();
    wait_for_field(&mut pair.reader, "master_link_status", "down");
    run(&mut pair.reader, "GET key", &bulk(b"value"));
    run(&mut pair.reader, "SET key other", READ_ONLY);
    pair.primary.start_again();
    pair.writer = pair.primary.connect("primary again: ");
    wait_for(&mut pair.reader, "DBSIZE", b":0\r\n");
    pair.write(&["SET new value"]);
    pair.wait_until_same(&["GET new", "DBSIZE"]);
}

#[test]
fn a_replica_can_take_over() {
    let mut pair = start_pair();
    pair.write(&["SET key value"]);
    pair.wait_until_same(&["GET key"]);
    run(&mut pair.writer, "REPLICAOF NO ONE", OK);
    run(
        &mut pair.writer,
        "REPLICAOF 127.0.0.1",
        b"-ERR wrong number of arguments for 'replicaof' command\r\n",
    );
    run(
        &mut pair.writer,
        "REPLICAOF 127.0.0.1 port",
        b"-ERR Invalid master port\r\n",
    );
    run(&mut pair.reader, "replicaof no one", OK);
    assert_eq!(field(&mut pair.reader, "role"), "master");
    wait_for_field(&mut pair.writer, "connected_slaves", "0");
    run(&mut pair.reader, "GET key", &bulk(b"value"));
    run(&mut pair.reader, "SET key newer", OK);
    pair.write(&["SET lost 1"]);
    run(&mut pair.reader, "GET lost", MISSING);

    follow(&mut pair.writer, &pair.replica);
    wait_for(&mut pair.writer, "GET key", &bulk(b"newer"));
    wait_for(&mut pair.writer, "GET lost", MISSING);
    run(&mut pair.writer, "SET key refused", READ_ONLY);
    run(&mut pair.reader, "SET key newest", OK);
    wait_for(&mut pair.writer, "GET key", &bulk(b"newest"));
}

#[test]
fn a_replica_follows_a_primary_with_a_password() {
    let [primary, replica] = [start_with_password("secret"), start()];
    let mut writer = primary.connect("primary: ");
    let mut reader = replica.connect("replica: ");
    run(&mut writer, "AUTH secret", OK);
    run(&mut writer, "SET key value", OK);
    give_primary_password(&mut reader, "secret");
    follow(&mut reader, &primary);
    wait_for(&mut reader, "GET key", &bulk(b"value"));
    wait_until_changes_arrive(&mut writer, &mut reader);
}

#[test]
fn published_messages_reach_subscribers_of_the_replica() {
    let mut pair = start_pair();
    let mut subscriber = pair.replica.connect("subscriber: ");
    send(&mut subscriber, "SUBSCRIBE news");
    subscriber.expect_reply(b"*3\r\n$9\r\nsubscribe\r\n$4\r\nnews\r\n:1\r\n");
    run(&mut pair.writer, "PUBLISH news hello", b":0\r\n");
    subscriber.expect_reply(&array(&["message", "news", "hello"]));
}
