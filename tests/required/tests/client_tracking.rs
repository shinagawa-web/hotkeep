use std::collections::BTreeMap;
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, request, run, start_server};

const PONG: &[u8] = b"+PONG\r\n";
const ONE: &[u8] = b"$1\r\n1\r\n";
const CHANNEL: &str = "__redis__:invalidate";
const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const ROUNDS: usize = 2000;
const WRITERS: usize = 3;

fn text(value: &str) -> String {
    format!("${}\r\n{value}\r\n", value.len())
}

fn list(keys: &[&str]) -> String {
    let keys: String = keys.iter().map(|key| text(key)).collect();
    format!("*{}\r\n{keys}", keys.matches('$').count())
}

fn told(keys: &[&str]) -> Vec<u8> {
    format!(">2\r\n{}{}", text("invalidate"), list(keys)).into()
}

fn told_all() -> Vec<u8> {
    format!(">2\r\n{}_\r\n", text("invalidate")).into()
}

fn told_in_channel(keys: &[&str]) -> Vec<u8> {
    format!("*3\r\n{}{}{}", text("message"), text(CHANNEL), list(keys)).into()
}

fn split(line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    request(&words)
}

/// The replies to the lines, whatever they are.
fn ask(connection: &mut Connection, lines: &[&str]) -> String {
    let requests = lines.iter().chain(&["PING"]).map(|line| split(line));
    connection.send(&requests.collect::<Vec<_>>().concat());
    let mut received = Vec::new();
    while !received.ends_with(PONG) {
        received.extend(connection.receive_exactly(1));
    }
    received.truncate(received.len() - PONG.len());
    String::from_utf8(received).unwrap()
}

fn expect_nothing(connection: &mut Connection) {
    run(connection, "PING", PONG);
}

fn id(connection: &mut Connection) -> String {
    ask(connection, &["CLIENT ID"])[1..].trim_end().into()
}

/// The second client keeps values.
fn start(options: &str) -> (OwnServer, Connection, Connection) {
    let server = start_server();
    let other = server.connect("other: ");
    let mut keeper = server.connect("keeper: ");
    ask(&mut keeper, &["HELLO 3"]);
    run(&mut keeper, &format!("CLIENT TRACKING ON{options}"), OK);
    (server, other, keeper)
}

fn listen(server: &OwnServer) -> (Connection, String) {
    let mut listener = server.connect("listener: ");
    let id = id(&mut listener);
    let subscribed = format!("*3\r\n{}{}:1\r\n", text("subscribe"), text(CHANNEL));
    let line = format!("SUBSCRIBE {CHANNEL}");
    run(&mut listener, &line, subscribed.as_bytes());
    (listener, id)
}

fn information(connection: &mut Connection, field: &str) -> usize {
    let found = ask(connection, &["INFO"]);
    let mut fields = found.lines().filter_map(|line| line.split_once(':'));
    let found = fields.find(|(name, _)| *name == field);
    found.expect(field).1.parse().unwrap()
}

#[test]
fn every_kind_of_change_is_told_once() {
    let (_server, mut other, mut keeper) = start("");
    for (before, read, change) in [
        ("SET key 1", "GET key", "SET key 2"),
        ("SET key 1", "GET key", "SET key 1"),
        ("SET key 1", "STRLEN key", "APPEND key 1"),
        ("SET key 1", "TTL key", "EXPIRE key 100"),
        ("SET key 1 EX 100", "PTTL key", "PERSIST key"),
        ("SET key 1", "EXISTS key", "DEL key"),
        ("SET key 1", "TYPE key", "UNLINK key"),
        ("SET key 1", "MGET key", "EXPIRE key -1"),
        ("SET key 1", "GET key", "RENAME key new"),
        ("SET new 1", "GET key", "RENAME new key"),
        ("SET new 1", "GET key", "COPY new key"),
        ("SET key 1", "GET key", "MOVE key 1"),
        ("SET key 1", "GETRANGE key 0 1", "SETRANGE key 1 1"),
        ("SET key 1", "GETBIT key 1", "SETBIT key 1 1"),
        ("SET key 1", "GET key", "GETEX key EX 100"),
        ("SET key 1", "GET key", "GETDEL key"),
        ("EXISTS key", "GET key", "SET key 1"),
        ("EXISTS key", "GET key", "INCR key"),
        ("EXISTS key", "EXISTS key", "PFADD key a"),
        ("HSET key a 1", "HGET key a", "HSET key b 1"),
        ("HSET key a 1", "HGETALL key", "HDEL key a"),
        ("HSET key a 1", "HGETALL key", "HEXPIRE key 100 FIELDS 1 a"),
        ("RPUSH key a", "LRANGE key 0 -1", "LPOP key"),
        ("RPUSH key a", "LLEN key", "LMOVE key other LEFT LEFT"),
        ("RPUSH key a", "LINDEX key 0", "LSET key 0 b"),
        ("SADD key a", "SMEMBERS key", "SADD key b"),
        ("SADD key a", "SISMEMBER key a", "SMOVE key other a"),
        ("ZADD key 1 a", "ZSCORE key a", "ZINCRBY key 1 a"),
        ("ZADD key 1 a", "ZRANGE key 0 -1", "ZPOPMIN key"),
        ("SADD other a", "SCARD key", "SUNIONSTORE key other"),
        ("XADD key 1-1 a 1", "XLEN key", "XADD key 2-1 a 1"),
        ("GEOADD key 1 1 a", "GEOPOS key a", "GEOADD key 2 2 a"),
    ] {
        println!("{before}, {read}, {change}");
        ask(&mut other, &["FLUSHALL", before]);
        keeper.expect_reply(&told_all());
        ask(&mut keeper, &[read]);
        ask(&mut other, &[change]);
        keeper.expect_reply(&told(&["key"]));
        ask(&mut other, &[change, "SET key 1", "SET key 2"]);
        expect_nothing(&mut keeper);
    }
}

#[test]
fn only_read_keys_are_told() {
    let (_server, mut other, mut keeper) = start("");
    let writes = [
        "SET a 1",
        "INCR b",
        "GETSET c 1",
        "SETNX d 1",
        "LPUSH e 1",
        "EVAL return(redis.call('SET',KEYS[1],'1')) 1 f",
    ];
    ask(&mut keeper, &writes);
    ask(&mut keeper, &["GET g", "GET h"]);
    ask(&mut other, &["DEL a b c d e f i", "SET h 1"]);
    keeper.expect_reply(&told(&["h"]));
    expect_nothing(&mut keeper);
}

#[test]
fn own_changes_are_told_after_the_reply() {
    let (_server, _other, mut keeper) = start("");
    let after = |reply: &str, keys: &[&str]| {
        let mut all = reply.as_bytes().to_vec();
        keys.iter().for_each(|key| all.extend(told(&[key])));
        all
    };
    ask(&mut keeper, &["GET a", "GET b"]);
    run(&mut keeper, "SET a 1", &after("+OK\r\n", &["a"]));
    ask(&mut keeper, &["GET a"]);
    for (line, reply) in [
        ("MULTI", "+OK"),
        ("INCR a", "+QUEUED"),
        ("INCR b", "+QUEUED"),
    ] {
        run(&mut keeper, line, format!("{reply}\r\n").as_bytes());
    }
    run(&mut keeper, "PING", b"+QUEUED\r\n");
    let replies = "*3\r\n:2\r\n:1\r\n+PONG\r\n";
    run(&mut keeper, "EXEC", &after(replies, &["a", "b"]));
    ask(&mut keeper, &["GET a"]);
    let script = "EVAL redis.call('DEL',KEYS[1])return{1,2} 1 a";
    run(&mut keeper, script, &after("*2\r\n:1\r\n:2\r\n", &["a"]));
}

#[test]
fn keys_read_in_transactions_and_scripts() {
    let (_server, mut other, mut keeper) = start("");
    for read in [
        &["MULTI", "GET key", "EXEC"][..],
        &["EVAL return(redis.call('GET','key')) 1 key"],
        &["EVAL_RO return(redis.call('GET','key')) 1 key"],
        &[
            "MULTI",
            "EVAL return(redis.call('GET','key')) 1 key",
            "EXEC",
        ],
    ] {
        println!("{read:?}");
        ask(&mut keeper, read);
        ask(&mut other, &["SET key 1"]);
        keeper.expect_reply(&told(&["key"]));
    }
    ask(&mut keeper, &["EVAL return(1) 1 key"]);
    ask(&mut other, &["SET key 1"]);
    expect_nothing(&mut keeper);
}

#[test]
fn keys_that_end_or_leave() {
    let (_server, mut other, mut keeper) = start("");
    ask(&mut other, &["SET key 1 PX 50"]);
    ask(&mut keeper, &["GET key"]);
    keeper.expect_reply(&told(&["key"]));
    ask(
        &mut other,
        &["HSET hash a 1", "HPEXPIRE hash 50 FIELDS 1 a"],
    );
    ask(&mut keeper, &["HGET hash a"]);
    keeper.expect_reply(&told(&["hash"]));
    ask(&mut other, &["SET key 1 EX 100"]);
    ask(&mut keeper, &["GET key"]);
    let lines = [
        "CONFIG SET maxmemory-policy volatile-ttl",
        "CONFIG SET maxmemory 1",
        "GET key",
    ];
    ask(&mut other, &lines);
    keeper.expect_reply(&told(&["key"]));
}

#[test]
fn all_keys_at_once() {
    let (_server, mut other, mut keeper) = start("");
    for line in ["FLUSHALL", "FLUSHDB", "FLUSHALL ASYNC", "SWAPDB 0 1"] {
        println!("{line}");
        ask(&mut keeper, &["GET key"]);
        ask(&mut other, &[line]);
        keeper.expect_reply(&told_all());
        run(&mut keeper, line, &[OK, &told_all()].concat());
        expect_nothing(&mut keeper);
    }
}

#[test]
fn own_changes_can_be_left_out() {
    let (_server, mut other, mut keeper) = start(" NOLOOP");
    ask(&mut keeper, &["GET a", "GET b", "SET a 1"]);
    expect_nothing(&mut keeper);
    ask(&mut other, &["SET a 1", "SET b 1"]);
    keeper.expect_reply(&told(&["b"]));
    expect_nothing(&mut keeper);
}

#[test]
fn chosen_reads() {
    let (_server, mut other, mut keeper) = start(" OPTIN");
    for (lines, is_told) in [
        (&["GET key"][..], false),
        (&["CLIENT CACHING YES", "GET key"], true),
        (&["CLIENT CACHING YES", "GET none", "GET key"], false),
        (&["CLIENT CACHING YES", "CLIENT ID", "GET key"], true),
        (
            &["CLIENT CACHING YES", "MULTI", "GET none", "GET key", "EXEC"],
            true,
        ),
    ] {
        println!("{lines:?}");
        let requests: Vec<_> = lines.iter().map(|line| split(line)).collect();
        keeper.send(&requests.concat());
        ask(&mut keeper, &[]);
        ask(&mut other, &["SET key 1"]);
        if is_told {
            keeper.expect_reply(&told(&["key"]));
        }
        expect_nothing(&mut keeper);
    }
}

#[test]
fn reads_that_are_left_out() {
    let (_server, mut other, mut keeper) = start(" OPTOUT");
    for (lines, is_told) in [
        (&["GET key"][..], true),
        (&["CLIENT CACHING NO", "GET key"], false),
        (&["CLIENT CACHING NO", "GET none", "GET key"], true),
    ] {
        println!("{lines:?}");
        ask(&mut keeper, lines);
        ask(&mut other, &["SET key 1"]);
        if is_told {
            keeper.expect_reply(&told(&["key"]));
        }
        expect_nothing(&mut keeper);
    }
}

#[test]
fn all_keys_with_a_prefix() {
    let (_server, mut other, mut keeper) = start(" BCAST PREFIX a: PREFIX b:");
    ask(&mut keeper, &["GET other"]);
    ask(&mut other, &["SET other 1", "SET a 1", "SET a:1 1"]);
    keeper.expect_reply(&told(&["a:1"]));
    ask(&mut other, &["MSET a:2 1 c:1 1 a:1 1"]);
    keeper.expect_reply(&told(&["a:1", "a:2"]));
    run(&mut keeper, "CLIENT TRACKING ON BCAST PREFIX c:", OK);
    ask(&mut other, &["SET c:1 1"]);
    keeper.expect_reply(&told(&["c:1"]));
    ask(&mut other, &["DEL b:1", "SET b:1 1 PX 30"]);
    keeper.expect_reply(&told(&["b:1"]));
    keeper.expect_reply(&told(&["b:1"]));
    run(&mut keeper, "SET a:1 1", &[OK, &told(&["a:1"])].concat());
    ask(&mut other, &["FLUSHALL"]);
    keeper.expect_reply(&told_all());
    expect_nothing(&mut keeper);
}

#[test]
fn all_keys_but_own_changes() {
    let (_server, mut other, mut keeper) = start(" BCAST NOLOOP");
    ask(&mut keeper, &["SET a 1"]);
    ask(&mut other, &["SET b 1"]);
    keeper.expect_reply(&told(&["b"]));
    expect_nothing(&mut keeper);
}

#[test]
fn told_to_another_client() {
    let (server, mut other, _keeper) = start("");
    let (mut listener, id) = listen(&server);
    let mut reader = server.connect("reader: ");
    let line = format!("CLIENT TRACKING ON REDIRECT {id}");
    run(&mut reader, &line, OK);
    run(&mut reader, "GET key", MISSING);
    ask(&mut other, &["SET key 1"]);
    listener.expect_reply(&told_in_channel(&["key"]));
    run(&mut reader, "GET key", ONE);
    run(&mut reader, "DEL key", b":1\r\n");
    listener.expect_reply(&told_in_channel(&["key"]));
    ask(&mut other, &["FLUSHALL"]);
    let all = format!("*3\r\n{}{}$-1\r\n", text("message"), text(CHANNEL));
    listener.expect_reply(all.as_bytes());
    expect_nothing(&mut reader);
}

#[test]
fn told_to_another_client_with_the_third_protocol() {
    let (server, mut other, mut target) = start("");
    run(&mut target, "CLIENT TRACKING OFF", OK);
    let id = id(&mut target);
    let mut reader = server.connect("reader: ");
    run(
        &mut reader,
        &format!("CLIENT TRACKING ON BCAST REDIRECT {id}"),
        OK,
    );
    ask(&mut other, &["SET key 1"]);
    target.expect_reply(&told(&["key"]));
    expect_nothing(&mut target);
}

#[test]
fn nothing_is_told_without_a_way() {
    let (server, mut other, _keeper) = start("");
    let mut target = server.connect("target: ");
    let id = id(&mut target);
    let mut reader = server.connect("reader: ");
    for line in [
        "CLIENT TRACKING ON".to_string(),
        format!("CLIENT TRACKING ON REDIRECT {id}"),
    ] {
        run(&mut reader, &line, OK);
        ask(&mut reader, &["GET key"]);
        ask(&mut other, &["SET key 1"]);
        expect_nothing(&mut reader);
        expect_nothing(&mut target);
    }
}

#[test]
fn a_client_that_is_gone() {
    let (server, mut other, mut keeper) = start("");
    let (listener, id) = listen(&server);
    let line = format!("CLIENT TRACKING ON REDIRECT {id}");
    run(&mut keeper, &line, OK);
    ask(&mut keeper, &["GET key"]);
    drop(listener);
    let deadline = Instant::now() + LIMIT;
    while ask(&mut other, &["CLIENT LIST"]).contains(&format!("id={id} ")) {
        assert!(Instant::now() < deadline, "the client is still there");
        sleep(PAUSE);
    }
    ask(&mut other, &["SET key 1"]);
    let broken = format!(">2\r\n{}:{id}\r\n", text("tracking-redir-broken"));
    keeper.expect_reply(broken.as_bytes());
    let shown = ask(&mut keeper, &["CLIENT TRACKINGINFO"]);
    assert!(shown.contains("broken_redirect"), "{shown:?}");
    assert!(ask(&mut keeper, &["CLIENT INFO"]).contains(" flags=tR "));
}

#[test]
fn the_end_of_tracking() {
    for end in ["CLIENT TRACKING OFF", "RESET"] {
        let (_server, mut other, mut keeper) = start("");
        ask(&mut keeper, &["GET key", end]);
        ask(&mut other, &["SET key 1", "FLUSHALL"]);
        expect_nothing(&mut keeper);
        run(&mut keeper, "CLIENT GETREDIR", b":-1\r\n");
        assert_eq!(information(&mut other, "tracking_clients"), 0);
    }
}

#[test]
fn messages_come_without_replies() {
    let (_server, mut other, mut keeper) = start("");
    ask(&mut keeper, &["GET key"]);
    keeper.send(&split("CLIENT REPLY OFF"));
    ask(&mut other, &["SET key 1"]);
    keeper.expect_reply(&told(&["key"]));
}

#[test]
fn the_state_is_shown() {
    let (server, _other, mut keeper) = start(" OPTIN NOLOOP");
    let (_listener, id) = listen(&server);
    let shown = |flags: &[&str], redirect: &str, prefixes: &[&str]| {
        let flags = list(flags).replacen('*', "~", 1);
        let (names, prefixes) = (["flags", "redirect", "prefixes"].map(text), list(prefixes));
        let [first, second, third] = names;
        format!("%3\r\n{first}{flags}{second}:{redirect}\r\n{third}{prefixes}")
    };
    let expect = |keeper: &mut Connection, reply: String, redirect: &str, flags: &str| {
        run(keeper, "CLIENT TRACKINGINFO", reply.as_bytes());
        let redirection = format!(":{redirect}\r\n");
        run(keeper, "CLIENT GETREDIR", redirection.as_bytes());
        let line = ask(keeper, &["CLIENT INFO"]);
        assert!(line.contains(&format!(" flags={flags} ")), "{line}");
        assert!(line.contains(&format!(" redir={redirect} ")), "{line}");
    };
    let reply = shown(&["on", "optin", "noloop"], "0", &[]);
    expect(&mut keeper, reply, "0", "t");
    run(&mut keeper, "CLIENT CACHING YES", OK);
    let reply = shown(&["on", "optin", "caching-yes", "noloop"], "0", &[]);
    run(&mut keeper, "CLIENT TRACKINGINFO", reply.as_bytes());
    run(&mut keeper, "CLIENT TRACKING OFF", OK);
    expect(&mut keeper, shown(&["off"], "-1", &[]), "-1", "N");
    let line = format!("CLIENT TRACKING ON OPTOUT REDIRECT {id}");
    run(&mut keeper, &line, OK);
    expect(&mut keeper, shown(&["on", "optout"], &id, &[]), &id, "t");
    run(&mut keeper, "CLIENT TRACKING OFF", OK);
    run(
        &mut keeper,
        "CLIENT TRACKING ON BCAST PREFIX b PREFIX a",
        OK,
    );
    let reply = shown(&["on", "bcast"], "0", &["a", "b"]);
    expect(&mut keeper, reply, "0", "tB");
}

#[test]
fn the_limit_for_read_keys() {
    let (_server, mut other, mut keeper) = start("");
    run(
        &mut other,
        "CONFIG GET tracking-table-max-keys",
        format!(
            "*2\r\n{}{}",
            text("tracking-table-max-keys"),
            text("1000000")
        )
        .as_bytes(),
    );
    ask(&mut keeper, &["MGET a b c", "GET a"]);
    assert_eq!(information(&mut other, "tracking_total_keys"), 3);
    assert_eq!(information(&mut other, "tracking_total_items"), 3);
    assert_eq!(information(&mut other, "tracking_total_prefixes"), 0);
    assert_eq!(information(&mut other, "tracking_clients"), 1);
    run(&mut other, "CONFIG SET tracking-table-max-keys 1", OK);
    let mut received = Vec::new();
    while received.len() < 2 * told(&["a"]).len() {
        received.extend(keeper.receive_exactly(1));
    }
    assert!(received.starts_with(b">2\r\n"));
    expect_nothing(&mut keeper);
    assert_eq!(information(&mut other, "tracking_total_keys"), 1);
}

#[test]
fn wrong_requests() {
    let (_server, mut other, mut keeper) = start(" BCAST PREFIX foo");
    let caching = "CLIENT CACHING can be called only when the client is in tracking mode with \
        OPTIN or OPTOUT mode enabled";
    let switched = "You can't switch BCAST mode on/off before disabling tracking for this \
        client, and then re-enabling it with a different mode.";
    let overlaps = "Prefixes for a single client must not overlap.";
    for (line, error) in [
        (
            "CLIENT TRACKING",
            "wrong number of arguments for 'client|tracking' command",
        ),
        ("CLIENT TRACKING MAYBE", "syntax error"),
        ("CLIENT TRACKING ON MAYBE", "syntax error"),
        ("CLIENT TRACKING ON REDIRECT", "syntax error"),
        (
            "CLIENT TRACKING ON REDIRECT a",
            "value is not an integer or out of range",
        ),
        (
            "CLIENT TRACKING ON REDIRECT 99999999",
            "The client ID you want redirect to does not exist",
        ),
        (
            "CLIENT TRACKING ON PREFIX a",
            "PREFIX option requires BCAST mode to be enabled",
        ),
        (
            "CLIENT TRACKING ON BCAST OPTIN",
            "OPTIN and OPTOUT are not compatible with BCAST",
        ),
        (
            "CLIENT TRACKING ON OPTIN OPTOUT",
            "You can't specify both OPTIN mode and OPTOUT mode",
        ),
        ("CLIENT CACHING YES", caching),
        (
            "CLIENT CACHING",
            "wrong number of arguments for 'client|caching' command",
        ),
    ] {
        run(&mut other, line, format!("-ERR {error}\r\n").as_bytes());
    }
    for (line, error) in [
        ("CLIENT TRACKING ON", switched.to_string()),
        (
            "CLIENT TRACKING ON BCAST PREFIX fo",
            format!("Prefix 'fo' overlaps with an existing prefix 'foo'. {overlaps}"),
        ),
        (
            "CLIENT TRACKING ON BCAST PREFIX a PREFIX ab",
            format!("Prefix 'a' overlaps with another provided prefix 'ab'. {overlaps}"),
        ),
        (
            "CLIENT CACHING YES",
            "CLIENT CACHING YES is only valid when tracking is enabled in OPTIN mode.".into(),
        ),
        (
            "CLIENT CACHING NO",
            "CLIENT CACHING NO is only valid when tracking is enabled in OPTOUT mode.".into(),
        ),
        ("CLIENT CACHING MAYBE", "syntax error".into()),
    ] {
        run(&mut keeper, line, format!("-ERR {error}\r\n").as_bytes());
    }
}

/// Reads pushed messages and one reply, and forgets the keys that are told.
fn read_reply(keeper: &mut Connection, kept: &mut BTreeMap<String, String>) -> String {
    let read_line = |keeper: &mut Connection| {
        let mut line = Vec::new();
        while !line.ends_with(b"\r\n") {
            line.extend(keeper.receive_exactly(1));
        }
        String::from_utf8(line).unwrap().trim_end().to_string()
    };
    loop {
        let start = read_line(keeper);
        if start != ">2" {
            return match start.as_bytes()[0] {
                b'$' => read_line(keeper),
                _ => start,
            };
        }
        let lines: Vec<_> = (0..5).map(|_| read_line(keeper)).collect();
        assert_eq!((&*lines[1], &*lines[2]), ("invalidate", "*1"));
        kept.remove(&lines[4]);
    }
}

#[test]
fn no_old_value_stays() {
    let (server, mut other, mut keeper) = start("");
    let names = ["a", "b"];
    ask(&mut other, &["MSET a 0 b 0"]);
    let mut kept = BTreeMap::new();
    scope(|scope| {
        for writer in 0..WRITERS {
            let mut writer_connection = server.connect("writer: ");
            scope.spawn(move || {
                for round in 0..ROUNDS {
                    let line = format!("SET {} {writer}-{round}", names[round % 2]);
                    run(&mut writer_connection, &line, OK);
                }
            });
        }
        for round in 0..ROUNDS {
            let name = names[round % 2];
            keeper.send(&split(&format!("GET {name}")));
            let value = read_reply(&mut keeper, &mut kept);
            kept.insert(name.into(), value);
        }
    });
    keeper.send(&split("PING"));
    assert_eq!(read_reply(&mut keeper, &mut kept), "+PONG");
    for (name, value) in kept {
        run(&mut other, &format!("GET {name}"), text(&value).as_bytes());
    }
}
