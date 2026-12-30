use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, OwnServer, array, bulk, count_present, exchange, expect_list, get,
    hgetall, key, request, run, set, set_many, start_server,
};

const OUT_OF_MEMORY: &[u8] = b"-OOM command not allowed when used memory > 'maxmemory'.\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const ONE: &[u8] = b":1\r\n";
const NONE: &[u8] = b":0\r\n";
const LARGE: usize = 1 << 20;

const DATA: &[&str] = &[
    "SET text v",
    "SET number 1",
    "SET fraction 1.5",
    "RPUSH list c a b",
    "HSET hash f 1 g 2",
    "SADD set a b",
    "SADD other-set b c",
    "ZADD sorted 1 a 2 b",
    "PFADD guess a",
    "GEOADD places 1 1 a 2 2 b",
];

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap()
}

fn fill(connection: &mut Connection) {
    for line in DATA {
        send(connection, line);
        let reply = read_line(connection);
        assert!(!reply.starts_with('-'), "{line} gave {reply:?}");
    }
    run(connection, "XADD stream 1-1 f v", &bulk(b"1-1"));
    run(connection, "XGROUP CREATE stream group 0", OK);
    run(connection, "SET ending v EX 1000", OK);
}

fn reach_limit(connection: &mut Connection) {
    run(connection, "CONFIG SET maxmemory-policy noeviction", OK);
    run(connection, "CONFIG SET maxmemory 1", OK);
}

fn start_full() -> (OwnServer, Connection) {
    let server = start_server();
    let mut connection = server.connect("");
    fill(&mut connection);
    reach_limit(&mut connection);
    (server, connection)
}

fn expect_unchanged(connection: &mut Connection) {
    run(connection, "DBSIZE", b":12\r\n");
    get(connection, b"text", &bulk(b"v"));
    get(connection, b"number", &bulk(b"1"));
    get(connection, b"fraction", &bulk(b"1.5"));
    get(connection, b"ending", &bulk(b"v"));
    expect_list(connection, b"list", &["c", "a", "b"]);
    hgetall(connection, b"hash", &[("f", "1"), ("g", "2")]);
    run(connection, "SCARD set", b":2\r\n");
    run(connection, "SCARD other-set", b":2\r\n");
    let sorted = array(&["a", "1", "b", "2"]);
    run(connection, "ZRANGE sorted 0 -1 WITHSCORES", &sorted);
    run(connection, "XLEN stream", ONE);
    run(connection, "PFCOUNT guess", ONE);
    run(connection, "ZCARD places", b":2\r\n");
}

fn check_refused(lines: &[&str]) {
    let (_server, mut connection) = start_full();
    for line in lines {
        println!("{line}");
        run(&mut connection, line, OUT_OF_MEMORY);
    }
    expect_unchanged(&mut connection);
}

fn check_allowed(steps: &[(&str, &[u8])]) {
    let (_server, mut connection) = start_full();
    for (line, reply) in steps {
        println!("{line}");
        run(&mut connection, line, reply);
    }
    run(&mut connection, "SET new v", OUT_OF_MEMORY);
}

fn wait_until_blocked(connection: &mut Connection) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        send(connection, "INFO clients");
        let start = read_line(connection);
        let length: usize = start[1..].trim_end().parse().unwrap();
        let text = connection.receive_exactly(length + 2);
        if String::from_utf8_lossy(&text).contains("blocked_clients:1\r\n") {
            return;
        }
        assert!(Instant::now() < deadline, "no client is blocked");
        sleep(Duration::from_millis(5));
    }
}

#[test]
fn string_writes_are_refused() {
    check_refused(&[
        "SET new v",
        "SET text w",
        "SET text w XX",
        "SET text w NX",
        "SET text w GET",
        "SETNX new v",
        "SETNX text w",
        "SETEX new 1000 v",
        "PSETEX new 1000000 v",
        "GETSET text w",
        "MSET new v newer v",
        "MSETNX new v newer v",
        "MSETEX 1 new v",
        "APPEND text w",
        "SETRANGE text 0 w",
        "INCR number",
        "INCRBY number 2",
        "INCRBYFLOAT fraction 1",
        "DECR number",
        "DECRBY number 2",
        "INCREX number",
    ]);
}

#[test]
fn bit_and_counting_writes_are_refused() {
    check_refused(&[
        "SETBIT number 1 1",
        "BITFIELD number SET u8 0 1",
        "BITOP AND new text number",
        "PFADD guess b",
        "PFADD new b",
        "PFMERGE new guess",
    ]);
}

#[test]
fn copies_are_refused() {
    check_refused(&["COPY text new", "RESTORE new 0 payload"]);
}

#[test]
fn list_writes_are_refused() {
    check_refused(&[
        "LPUSH list d",
        "RPUSH list d",
        "LPUSH new d",
        "LPUSHX list d",
        "RPUSHX list d",
        "LPUSHX new d",
        "LINSERT list BEFORE a d",
        "LSET list 0 d",
        "LMOVE list new LEFT RIGHT",
        "LMOVE list list LEFT RIGHT",
        "RPOPLPUSH list new",
        "SORT list ALPHA STORE new",
    ]);
}

#[test]
fn hash_writes_are_refused() {
    check_refused(&[
        "HSET hash h 3",
        "HSET new f 1",
        "HMSET hash h 3",
        "HSETNX hash h 3",
        "HSETNX hash f 3",
        "HINCRBY hash f 1",
        "HINCRBYFLOAT hash f 1",
        "HSETEX hash EX 1000 FIELDS 1 f 3",
    ]);
}

#[test]
fn set_writes_are_refused() {
    check_refused(&[
        "SADD set c",
        "SADD set a",
        "SADD new a",
        "SUNIONSTORE new set other-set",
        "SINTERSTORE new set other-set",
        "SDIFFSTORE new set other-set",
    ]);
}

#[test]
fn sorted_set_writes_are_refused() {
    check_refused(&[
        "ZADD sorted 3 c",
        "ZADD new 3 c",
        "ZINCRBY sorted 1 a",
        "ZRANGESTORE new sorted 0 -1",
        "ZUNIONSTORE new 1 sorted",
        "ZINTERSTORE new 1 sorted",
        "ZDIFFSTORE new 1 sorted",
        "GEOADD places 3 3 c",
        "GEOSEARCHSTORE new places FROMMEMBER a BYRADIUS 1000 km",
        "GEORADIUS places 1 1 1000 km STORE new",
        "GEORADIUSBYMEMBER places a 1000 km STORE new",
    ]);
}

#[test]
fn stream_writes_are_refused() {
    check_refused(&[
        "XADD stream 2-1 f v",
        "XADD stream MAXLEN 1 2-1 f v",
        "XADD new 2-1 f v",
        "XSETID stream 5-1",
        "XGROUP CREATE stream second 0",
        "XGROUP CREATE new group 0 MKSTREAM",
        "XGROUP CREATECONSUMER stream group reader",
    ]);
}

#[test]
fn blocking_moves_are_refused() {
    check_refused(&[
        "BLMOVE list new LEFT RIGHT 0",
        "BRPOPLPUSH list new 0",
        "BLMOVE missing new LEFT RIGHT 0",
        "BRPOPLPUSH missing new 0",
    ]);
}

#[test]
fn waiting_move_is_refused_when_an_element_comes() {
    let server = start_server();
    let mut connection = server.connect("first: ");
    let mut waiting = server.connect("waiting: ");
    send(&mut waiting, "BLMOVE late moved LEFT RIGHT 0");
    wait_until_blocked(&mut connection);
    reach_limit(&mut connection);
    let push = b"#!lua flags=allow-oom\nreturn redis.call('RPUSH', 'late', 'a')";
    exchange(&mut connection, &request(&[b"EVAL", push, b"0"]), ONE);
    waiting.expect_reply(OUT_OF_MEMORY);
    run(&mut connection, "EXISTS moved", NONE);
    expect_list(&mut connection, b"late", &["a"]);
}

#[test]
fn commands_that_could_write_are_refused() {
    check_refused(&[
        "BITFIELD number GET u8 0",
        "SORT list ALPHA",
        "GEORADIUS places 1 1 1000 km",
        "GEORADIUSBYMEMBER places a 1000 km",
    ]);
    check_allowed(&[
        ("BITFIELD_RO number GET u8 0", b"*1\r\n:49\r\n"),
        ("SORT_RO list ALPHA", &array(&["a", "b", "c"])),
        ("GEORADIUS_RO places 1 1 1000 km", &array(&["a", "b"])),
    ]);
}

#[test]
fn reading_goes_on() {
    check_allowed(&[
        ("GET text", &bulk(b"v")),
        ("MGET text number", &array(&["v", "1"])),
        ("STRLEN text", ONE),
        ("GETRANGE text 0 0", &bulk(b"v")),
        ("GETEX text", &bulk(b"v")),
        ("BITCOUNT text", b":5\r\n"),
        ("PFCOUNT guess", ONE),
        ("EXISTS text", ONE),
        ("TYPE text", b"+string\r\n"),
        ("TOUCH text", ONE),
        ("OBJECT ENCODING number", &bulk(b"int")),
        ("TTL text", b":-1\r\n"),
        ("KEYS tex*", &array(&["text"])),
        ("DBSIZE", b":12\r\n"),
        ("LLEN list", b":3\r\n"),
        ("LRANGE list 0 -1", &array(&["c", "a", "b"])),
        ("HGET hash f", &bulk(b"1")),
        ("HGETEX hash FIELDS 1 f", &array(&["1"])),
        ("SISMEMBER set a", ONE),
        ("SINTER set other-set", &array(&["b"])),
        ("ZRANGE sorted 0 -1", &array(&["a", "b"])),
        ("ZSCORE sorted b", &bulk(b"2")),
        ("GEODIST places a b km", &bulk(b"157.2701")),
        ("XLEN stream", ONE),
        ("PING", b"+PONG\r\n"),
        ("ECHO a", &bulk(b"a")),
        ("PUBLISH channel a", NONE),
        ("WATCH text", OK),
        ("UNWATCH", OK),
    ]);
}

#[test]
fn removing_goes_on() {
    check_allowed(&[
        ("DEL text", ONE),
        ("UNLINK fraction", ONE),
        ("GETDEL number", &bulk(b"1")),
        ("DELIFEQ ending v", ONE),
        ("LPOP list", &bulk(b"c")),
        ("RPOP list", &bulk(b"b")),
        ("LREM list 0 missing", NONE),
        ("LTRIM list 0 0", OK),
        ("HDEL hash f", ONE),
        ("HGETDEL hash FIELDS 1 g", &array(&["2"])),
        ("SREM set a", ONE),
        ("SPOP set", &bulk(b"b")),
        ("ZREM sorted a", ONE),
        ("ZREMRANGEBYSCORE sorted 5 6", NONE),
        ("ZREMRANGEBYRANK sorted 0 0", ONE),
        ("XDEL stream 1-1", ONE),
        ("XTRIM stream MAXLEN 0", NONE),
        ("DBSIZE", b":5\r\n"),
        ("LRANGE list 0 -1", &array(&["a"])),
        ("EXISTS text number fraction ending", NONE),
        ("EXISTS hash set sorted", NONE),
        ("XLEN stream", NONE),
    ]);
}

#[test]
fn taking_elements_goes_on() {
    let taken = b"*2\r\n$4\r\nlist\r\n*1\r\n$1\r\na\r\n";
    let least = b"*2\r\n$6\r\nplaces\r\n*1\r\n*2\r\n$1\r\na\r\n$16\r\n3377822707026402\r\n";
    let (_server, mut connection) = start_full();
    run(&mut connection, "BLPOP list 0", &array(&["list", "c"]));
    run(&mut connection, "BRPOP list 0", &array(&["list", "b"]));
    run(&mut connection, "LMPOP 1 list LEFT", taken);
    run(&mut connection, "BLPOP list 0.01", b"*-1\r\n");
    run(&mut connection, "ZPOPMIN sorted", &array(&["a", "1"]));
    let last = array(&["sorted", "b", "2"]);
    run(&mut connection, "BZPOPMAX sorted 0", &last);
    run(
        &mut connection,
        "ZSCORE places a",
        &bulk(b"3377822707026402"),
    );
    run(&mut connection, "ZMPOP 1 places MIN", least);
    run(&mut connection, "SMOVE set other-set a", ONE);
    run(&mut connection, "SCARD other-set", b":3\r\n");
    run(&mut connection, "LPUSH list a", OUT_OF_MEMORY);
}

#[test]
fn groups_of_streams_go_on() {
    let entry =
        b"*1\r\n*2\r\n$6\r\nstream\r\n*1\r\n*2\r\n$3\r\n1-1\r\n*2\r\n$1\r\nf\r\n$1\r\nv\r\n";
    check_allowed(&[
        ("XREADGROUP GROUP group reader STREAMS stream >", entry),
        ("XCLAIM stream group next 0 1-1 JUSTID", &array(&["1-1"])),
        ("XACK stream group 1-1", ONE),
        ("XGROUP SETID stream group 0", OK),
        ("XGROUP DELCONSUMER stream group reader", NONE),
        ("XGROUP DESTROY stream group", ONE),
    ]);
}

#[test]
fn end_times_and_names_go_on() {
    check_allowed(&[
        ("EXPIRE text 1000", ONE),
        ("PEXPIRE text 1000000", ONE),
        ("EXPIREAT text 4102444800", ONE),
        ("PEXPIREAT text 4102444800000", ONE),
        ("EXPIRETIME text", b":4102444800\r\n"),
        ("GETEX number EXAT 4102444800", &bulk(b"1")),
        ("EXPIRETIME number", b":4102444800\r\n"),
        ("PERSIST text", ONE),
        ("TTL text", b":-1\r\n"),
        ("PERSIST ending", ONE),
        ("HEXPIRE hash 1000 FIELDS 1 f", b"*1\r\n:1\r\n"),
        ("HPERSIST hash FIELDS 1 f", b"*1\r\n:1\r\n"),
        ("RENAME text renamed", OK),
        ("RENAMENX number numbered", ONE),
        ("MGET renamed numbered", &array(&["v", "1"])),
        ("EXISTS text number", NONE),
        ("DBSIZE", b":12\r\n"),
        ("MOVE renamed 1", ONE),
        ("DBSIZE", b":11\r\n"),
    ]);
}

#[test]
fn flush_goes_on() {
    for line in ["FLUSHALL", "FLUSHDB"] {
        let (_server, mut connection) = start_full();
        run(&mut connection, "SET new v", OUT_OF_MEMORY);
        run(&mut connection, line, OK);
        run(&mut connection, "DBSIZE", NONE);
        run(&mut connection, "CONFIG SET maxmemory 0", OK);
        run(&mut connection, "SET new v", OK);
    }
}

#[test]
fn wrong_number_of_arguments_comes_first() {
    let (_server, mut connection) = start_full();
    for (line, name) in [
        ("SET new", "set"),
        ("SETEX new 10", "setex"),
        ("LPUSH list", "lpush"),
        ("HSET hash f", "hset"),
        ("COPY text", "copy"),
        ("GET", "get"),
        ("DEL", "del"),
    ] {
        println!("{line}");
        let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
        run(&mut connection, line, error.as_bytes());
    }
    for line in ["MSET new v newer", "SET new v"] {
        println!("{line}");
        run(&mut connection, line, OUT_OF_MEMORY);
    }
    expect_unchanged(&mut connection);
}

#[test]
fn limit_comes_before_other_errors() {
    check_refused(&[
        "SET new v BAD",
        "SETEX new 0 v",
        "LPUSH text v",
        "INCR text",
        "HSET text f v",
        "SADD list a",
        "ZADD sorted x a",
        "XADD stream bad f v",
        "LSET missing 0 v",
        "LINSERT missing BEFORE a b",
        "COPY missing new",
        "BLMOVE list new BAD RIGHT 0",
    ]);
    check_allowed(&[
        ("LPOP text", WRONG_TYPE),
        ("GET hash", WRONG_TYPE),
        (
            "EXPIRE text x",
            b"-ERR value is not an integer or out of range\r\n",
        ),
        ("GETEX text BAD", b"-ERR syntax error\r\n"),
    ]);
}

#[test]
fn writes_work_again_after_the_limit_is_raised() {
    for limit in ["0", "1gb"] {
        let (_server, mut connection) = start_full();
        run(&mut connection, "SET new v", OUT_OF_MEMORY);
        run(&mut connection, "RPUSH list d", OUT_OF_MEMORY);
        let raise = format!("CONFIG SET maxmemory {limit}");
        run(&mut connection, &raise, OK);
        expect_unchanged(&mut connection);
        run(&mut connection, "SET new v", OK);
        run(&mut connection, "RPUSH list d", b":4\r\n");
        run(&mut connection, "INCR number", b":2\r\n");
        run(&mut connection, "DBSIZE", b":13\r\n");
        run(&mut connection, "CONFIG SET maxmemory 1", OK);
        run(&mut connection, "SET newer v", OUT_OF_MEMORY);
        get(&mut connection, b"new", &bulk(b"v"));
    }
}

#[test]
fn many_keys_stay() {
    let server = start_server();
    let mut connection = server.connect("");
    set_many(&mut connection, "many", 0..5000, 100);
    reach_limit(&mut connection);
    for number in 0..100 {
        let refused = key("refused", number);
        let line = request(&[b"SET", &refused, b"v"]);
        exchange(&mut connection, &line, OUT_OF_MEMORY);
    }
    run(&mut connection, "DBSIZE", b":5000\r\n");
    assert_eq!(count_present(&mut connection, "many", 0..5000), 5000);
}

#[test]
fn server_fills_up_and_goes_on_after_del() {
    let server = start_server();
    let mut connection = server.connect("");
    run(
        &mut connection,
        "CONFIG SET maxmemory-policy noeviction",
        OK,
    );
    run(&mut connection, "CONFIG SET maxmemory 20mb", OK);
    let value = vec![b'v'; LARGE];
    let mut stored = 0;
    loop {
        connection.send(&request(&[b"SET", &key("large", stored), &value]));
        let reply = read_line(&mut connection);
        if reply.as_bytes() != OK {
            assert_eq!(reply.as_bytes(), OUT_OF_MEMORY);
            break;
        }
        stored += 1;
        assert!(stored <= 25, "25 MB were stored with a limit of 20 MB");
    }
    assert!(stored >= 10, "only {stored} MB were stored");
    run(
        &mut connection,
        "DBSIZE",
        format!(":{stored}\r\n").as_bytes(),
    );
    for number in 0..stored {
        let length = request(&[b"STRLEN", &key("large", number)]);
        exchange(&mut connection, &length, format!(":{LARGE}\r\n").as_bytes());
    }
    for number in 0..5 {
        let del = request(&[b"DEL", &key("large", number)]);
        exchange(&mut connection, &del, ONE);
    }
    set(&mut connection, b"new", &value);
    get(&mut connection, &key("large", 0), MISSING);
    run(
        &mut connection,
        "DBSIZE",
        format!(":{}\r\n", stored - 4).as_bytes(),
    );
}
