use std::thread::sleep;
use std::time::Duration;
use support::{Connection, MISSING, OK, bulk, request, run, start_server};

const END: &[u8] = b"end-of-the-reply";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const KEYS: [&str; 13] = [
    "FLUSHALL",
    "SET s hello",
    "SET n 5",
    "RPUSH l 1 2 3",
    "HSET h f v g w",
    "SADD t a b",
    "SADD t2 b c",
    "ZADD z 1 a 2 b",
    "ZADD z2 1 a",
    "XADD x 1-1 f v",
    "GEOADD g 13.3 38.1 p",
    "PFADD p a",
    "PFADD p2 b",
];

fn skip_reply(connection: &mut Connection, words: &[&str]) {
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    connection.send(&[request(&words), request(&[b"PING", END])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(&bulk(END)) {
        reply.extend(connection.receive_exactly(1));
    }
}

fn read_text(connection: &mut Connection) -> String {
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn information(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    read_text(connection)
}

fn find<'a>(text: &'a str, name: &str) -> &'a str {
    let mut lines = text.lines().filter_map(|line| line.split_once(':'));
    let found = lines.find(|(field, _)| *field == name);
    let Some((_, value)) = found else {
        panic!("INFO has no {name}: {text:?}");
    };
    value
}

fn number(text: &str, name: &str) -> u64 {
    let value = find(text, name);
    let number = value.parse();
    number.unwrap_or_else(|_| panic!("{name} is {value:?}"))
}

fn hits_and_misses(connection: &mut Connection) -> (u64, u64) {
    let text = information(connection, "INFO stats");
    let hits = number(&text, "keyspace_hits");
    (hits, number(&text, "keyspace_misses"))
}

fn skip_line(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').collect();
    skip_reply(connection, &words);
}

fn check_counts(commands: &[(&str, u64, u64)]) {
    let server = start_server();
    let connection = &mut server.connect("");
    let mut wrong = Vec::new();
    for (line, hits, misses) in commands {
        for line in KEYS {
            skip_line(connection, line);
        }
        let before = hits_and_misses(connection);
        skip_line(connection, line);
        let after = hits_and_misses(connection);
        let counted = (after.0 - before.0, after.1 - before.1);
        if counted != (*hits, *misses) {
            wrong.push(format!(
                "{line}: expected {:?}, counted {counted:?}",
                (hits, misses)
            ));
        }
    }
    assert!(wrong.is_empty(), "hits and misses: {wrong:#?}");
}

fn check_added(connection: &mut Connection, before: (u64, u64), hits: u64, misses: u64) {
    let after = hits_and_misses(connection);
    assert_eq!(after, (before.0 + hits, before.1 + misses));
}

#[test]
fn hits_and_misses_of_strings() {
    check_counts(&[
        ("GET s", 1, 0),
        ("GET no", 0, 1),
        ("STRLEN s", 1, 0),
        ("STRLEN no", 0, 1),
        ("GETRANGE s 0 1", 1, 0),
        ("GETRANGE no 0 1", 0, 1),
        ("SUBSTR s 0 1", 1, 0),
        ("GETEX s", 1, 0),
        ("GETEX no", 0, 1),
        ("GETEX s EX 100", 1, 0),
        ("GETEX s PERSIST", 1, 0),
        ("GETDEL n", 1, 0),
        ("GETDEL no", 0, 1),
        ("GETSET s x", 1, 0),
        ("GETSET no2 x", 0, 1),
        ("SET s x GET", 1, 0),
        ("SET no3 x GET", 0, 1),
        ("GETBIT s 1", 1, 0),
        ("GETBIT no 1", 0, 1),
        ("BITCOUNT s", 1, 0),
        ("BITCOUNT no", 0, 1),
        ("BITPOS s 1", 1, 0),
        ("BITFIELD s GET u8 0", 1, 0),
        ("BITFIELD_RO s GET u8 0", 1, 0),
    ]);
}

#[test]
fn hits_and_misses_of_hashes() {
    check_counts(&[
        ("HGET h f", 1, 0),
        ("HGET h nof", 1, 0),
        ("HGET no f", 0, 1),
        ("HMGET h f g", 1, 0),
        ("HMGET no f g", 0, 1),
        ("HGETALL h", 1, 0),
        ("HGETALL no", 0, 1),
        ("HKEYS h", 1, 0),
        ("HVALS h", 1, 0),
        ("HLEN h", 1, 0),
        ("HLEN no", 0, 1),
        ("HEXISTS h f", 1, 0),
        ("HEXISTS h nof", 1, 0),
        ("HSTRLEN h f", 1, 0),
        ("HRANDFIELD h", 1, 0),
        ("HRANDFIELD no", 0, 1),
        ("HSCAN h 0", 1, 0),
        ("HSCAN no 0", 0, 1),
        ("HGETEX h FIELDS 1 f", 1, 0),
        ("HTTL h FIELDS 1 f", 1, 0),
    ]);
}

#[test]
fn hits_and_misses_of_lists() {
    check_counts(&[
        ("LRANGE l 0 -1", 1, 0),
        ("LRANGE no 0 -1", 0, 1),
        ("LLEN l", 1, 0),
        ("LLEN no", 0, 1),
        ("LINDEX l 0", 1, 0),
        ("LINDEX l 9", 1, 0),
        ("LINDEX no 0", 0, 1),
        ("LPOS l 1", 1, 0),
        ("LPOS no 1", 0, 1),
        ("SORT l", 1, 0),
        ("SORT_RO l", 1, 0),
        ("SORT_RO no", 0, 1),
    ]);
}

#[test]
fn hits_and_misses_of_sets() {
    check_counts(&[
        ("SCARD t", 1, 0),
        ("SCARD no", 0, 1),
        ("SISMEMBER t a", 1, 0),
        ("SISMEMBER t zz", 1, 0),
        ("SMISMEMBER t a b", 1, 0),
        ("SMISMEMBER no a", 0, 1),
        ("SMEMBERS t", 1, 0),
        ("SMEMBERS no", 0, 1),
        ("SRANDMEMBER t", 1, 0),
        ("SRANDMEMBER no", 0, 1),
        ("SSCAN t 0", 1, 0),
        ("SSCAN no 0", 0, 1),
    ]);
}

#[test]
fn hits_and_misses_of_sorted_sets() {
    check_counts(&[
        ("ZSCORE z a", 1, 0),
        ("ZSCORE z q", 1, 0),
        ("ZSCORE no a", 0, 1),
        ("ZMSCORE z a b", 1, 0),
        ("ZMSCORE no a", 0, 1),
        ("ZRANGE z 0 -1", 1, 0),
        ("ZRANGE no 0 -1", 0, 1),
        ("ZREVRANGE z 0 -1", 1, 0),
        ("ZRANGEBYSCORE z 0 5", 1, 0),
        ("ZRANGEBYLEX z - +", 1, 0),
        ("ZRANK z a", 1, 0),
        ("ZREVRANK z a", 1, 0),
        ("ZCARD z", 1, 0),
        ("ZCARD no", 0, 1),
        ("ZCOUNT z 0 5", 1, 0),
        ("ZLEXCOUNT z - +", 1, 0),
        ("ZRANDMEMBER z", 1, 0),
        ("ZRANDMEMBER no", 0, 1),
        ("ZSCAN z 0", 1, 0),
        ("ZSCAN no 0", 0, 1),
        ("GEOPOS g p", 1, 0),
        ("GEOPOS no p", 0, 1),
        ("GEOHASH g p", 1, 0),
        ("GEODIST g p p", 1, 0),
        ("GEOSEARCH g FROMMEMBER p BYRADIUS 1 km", 1, 0),
    ]);
}

#[test]
fn hits_and_misses_of_streams() {
    check_counts(&[
        ("XLEN x", 1, 0),
        ("XLEN no", 0, 1),
        ("XRANGE x - +", 1, 0),
        ("XRANGE no - +", 0, 1),
        ("XREVRANGE x + -", 1, 0),
        ("XINFO STREAM x", 1, 0),
    ]);
}

#[test]
fn hits_and_misses_of_whole_keys() {
    check_counts(&[
        ("TTL s", 1, 0),
        ("TTL no", 0, 1),
        ("PTTL s", 1, 0),
        ("PTTL no", 0, 1),
        ("EXPIRETIME s", 1, 0),
        ("EXPIRETIME no", 0, 1),
        ("PEXPIRETIME no", 0, 1),
        ("TYPE s", 1, 0),
        ("TYPE no", 0, 1),
        ("EXISTS s", 1, 0),
        ("EXISTS no", 0, 1),
        ("DUMP s", 1, 0),
        ("DUMP no", 0, 1),
        ("OBJECT ENCODING s", 1, 0),
        ("OBJECT ENCODING no", 0, 1),
        ("OBJECT IDLETIME s", 1, 0),
        ("COPY s cc", 1, 0),
        ("COPY no cc", 0, 1),
        ("COPY s n", 1, 0),
    ]);
}

#[test]
fn hits_and_misses_of_commands_with_several_keys() {
    check_counts(&[
        ("MGET s no n", 2, 1),
        ("MGET s l", 2, 0),
        ("EXISTS s no s", 2, 1),
        ("TOUCH s no", 1, 1),
        ("SINTER t t2", 2, 0),
        ("SINTER t no", 1, 1),
        ("SINTER no t", 1, 1),
        ("SUNION t t2 no", 2, 1),
        ("SDIFF t t2", 2, 0),
        ("SDIFF no t", 1, 1),
        ("SINTERCARD 2 t t2", 2, 0),
        ("ZINTER 2 z z2", 2, 0),
        ("ZUNION 2 z no", 1, 1),
        ("ZDIFF 2 z z2", 2, 0),
        ("ZINTERCARD 2 z z2", 2, 0),
        ("LCS s n", 2, 0),
        ("LCS s no", 1, 1),
        ("PFCOUNT p", 1, 0),
        ("PFCOUNT no", 0, 1),
        ("PFCOUNT p p2", 2, 0),
    ]);
}

#[test]
fn hits_and_misses_of_commands_that_store_what_they_read() {
    check_counts(&[
        ("BITOP NOT d s", 1, 0),
        ("BITOP AND d s no", 1, 1),
        ("SINTERSTORE d t t2", 2, 0),
        ("SUNIONSTORE d t no", 1, 1),
        ("SDIFFSTORE d t no", 1, 1),
        ("ZRANGESTORE d z 0 -1", 1, 0),
        ("ZUNIONSTORE d 2 z z2", 2, 0),
        ("GEOSEARCHSTORE d g FROMMEMBER p BYRADIUS 1 km", 1, 0),
    ]);
}

#[test]
fn hits_and_misses_of_keys_of_a_wrong_type() {
    check_counts(&[
        ("GET l", 1, 0),
        ("HGET s f", 1, 0),
        ("LRANGE s 0 1", 1, 0),
        ("GETEX l", 1, 0),
        ("SET l x GET", 1, 0),
    ]);
}

#[test]
fn commands_that_count_no_hit_and_no_miss() {
    let commands = [
        "SET s x",
        "SET s x NX",
        "SETNX s x",
        "INCR n",
        "INCR no",
        "INCRBYFLOAT n 1",
        "APPEND s x",
        "SETRANGE s 0 a",
        "DEL s",
        "DEL no",
        "UNLINK no",
        "EXPIRE s 100",
        "EXPIRE no 100",
        "PERSIST s",
        "RENAME s s9",
        "MOVE s 1",
        "HSET h a b",
        "HSETNX h f v",
        "HDEL h f",
        "HINCRBY h q 1",
        "RPUSH l 1",
        "LPUSHX no 1",
        "LPOP l",
        "LPOP no",
        "LMOVE l l2 LEFT RIGHT",
        "BLPOP l 0",
        "LMPOP 2 no l LEFT",
        "LSET l 0 x",
        "LTRIM l 0 0",
        "SADD t q",
        "SREM t a",
        "SPOP t",
        "SMOVE t t2 a",
        "ZADD z 3 c",
        "ZREM z a",
        "ZINCRBY z 1 a",
        "ZPOPMIN z",
        "XADD x * a b",
        "XDEL x 1-1",
        "WATCH s no",
        "MEMORY USAGE s",
        "MEMORY USAGE no",
        "KEYS *",
        "SCAN 0",
        "RANDOMKEY",
        "DBSIZE",
        "GET",
        "GETRANGE",
    ];
    check_counts(&commands.map(|line| (line, 0, 0)));
}

#[test]
fn xread_counts_a_key_twice() {
    check_counts(&[
        ("XREAD STREAMS x 0", 2, 0),
        ("XREAD STREAMS no 0", 0, 2),
        ("XREAD COUNT 1 STREAMS x no 0 0", 2, 2),
    ]);
}

#[test]
fn pfmerge_counts_its_target_too() {
    check_counts(&[("PFMERGE d p p2", 2, 1)]);
}

#[test]
fn sort_counts_the_keys_of_its_patterns() {
    check_counts(&[("SORT l BY w_* GET n_*", 1, 6)]);
}

#[test]
fn hits_and_misses_inside_a_transaction() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "SET s hello", OK);
    let before = hits_and_misses(connection);
    run(connection, "MULTI", OK);
    run(connection, "GET s", QUEUED);
    run(connection, "DISCARD", OK);
    check_added(connection, before, 0, 0);
    run(connection, "MULTI", OK);
    for line in ["GET s", "GET no", "EXISTS s no"] {
        run(connection, line, QUEUED);
    }
    run(connection, "EXEC", b"*3\r\n$5\r\nhello\r\n$-1\r\n:1\r\n");
    check_added(connection, before, 2, 2);
}

#[test]
fn hits_and_misses_inside_a_script() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "SET s hello", OK);
    let before = hits_and_misses(connection);
    let script = b"redis.call('GET', KEYS[1]) redis.pcall('LLEN', KEYS[1]) \
        redis.call('SET', KEYS[1], 'x') return redis.call('MGET', KEYS[1], KEYS[2])";
    connection.send(&request(&[b"EVAL", script, b"2", b"{a}s", b"{a}no"]));
    connection.expect_reply(b"*2\r\n$1\r\nx\r\n$-1\r\n");
    check_added(connection, before, 1, 3);
}

#[test]
fn hits_and_misses_of_all_connections_are_added_up() {
    const CLIENTS: u64 = 20;
    let server = start_server();
    let mut connections: Vec<_> = (0..CLIENTS).map(|_| server.connect("")).collect();
    let before = hits_and_misses(&mut connections[0]);
    for (number, connection) in connections.iter_mut().enumerate() {
        run(connection, &format!("SET key-{number} v"), OK);
        run(connection, &format!("GET key-{number}"), &bulk(b"v"));
        run(connection, "GET key-0", &bulk(b"v"));
        run(connection, &format!("GET no-{number}"), MISSING);
    }
    for connection in &mut connections {
        check_added(connection, before, 2 * CLIENTS, CLIENTS);
    }
    let mut last = connections.pop().unwrap();
    drop(connections);
    check_added(&mut last, before, 2 * CLIENTS, CLIENTS);
}

#[test]
fn reading_a_key_that_ran_out_is_a_miss() {
    let server = start_server();
    let connection = &mut server.connect("");
    let before = hits_and_misses(connection);
    for line in ["GET s", "STRLEN s", "EXISTS s", "TTL s"] {
        run(connection, "SET s v PX 1", OK);
        sleep(Duration::from_millis(20));
        skip_line(connection, line);
    }
    check_added(connection, before, 0, 4);
}
