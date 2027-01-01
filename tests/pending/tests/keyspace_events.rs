use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);
const FENCE: &str = "fence";
const SETTING: &str = "notify-keyspace-events";

// A command, then the events it makes: a letter of the setting, the name and the key.
const STRINGS: &[(&str, &str)] = &[
    ("SET a 1", "n:new:a $:set:a"),
    ("SET a 2", "$:set:a"),
    ("SET a 2 EX 100", "$:set:a g:expire:a"),
    ("SET a 3 KEEPTTL", "$:set:a"),
    ("SET a 4 NX", ""),
    ("SETNX b 1", "n:new:b $:set:b"),
    ("SETNX b 1", ""),
    ("SETEX c 100 1", "n:new:c $:set:c g:expire:c"),
    ("PSETEX c 100000 1", "$:set:c g:expire:c"),
    ("GETSET a 5", "$:set:a"),
    ("MSET a 1 d 2", "$:set:a n:new:d $:set:d"),
    ("MSETNX e 1 f 2", "n:new:e $:set:e n:new:f $:set:f"),
    ("MSETNX e 1 g 2", ""),
    ("APPEND a 1", "$:append:a"),
    ("SETRANGE a 1 xy", "$:setrange:a"),
    ("SETRANGE none 1 \"\"", ""),
    ("DEL none", ""),
    ("INCR d", "$:incrby:d"),
    ("DECR d", "$:incrby:d"),
    ("INCRBY d 5", "$:incrby:d"),
    ("DECRBY d 5", "$:incrby:d"),
    ("INCRBYFLOAT d 1.5", "$:incrbyfloat:d"),
    ("INCR new", "n:new:new $:incrby:new"),
    ("SETBIT bits 1 1", "n:new:bits $:setbit:bits"),
    ("BITFIELD bits SET u8 0 255", "$:setbit:bits"),
    ("BITFIELD bits GET u8 0", ""),
    ("BITOP NOT other bits", "n:new:other $:set:other"),
    ("BITOP NOT other none", "m:keymiss:none g:del:other"),
    ("PFADD log a", "n:new:log $:pfadd:log"),
    ("PFADD log a", ""),
    ("PFMERGE sum log", "m:keymiss:sum n:new:sum $:pfadd:sum"),
    ("GETEX a EX 100", "g:expire:a"),
    ("GETEX a PERSIST", "g:persist:a"),
    ("GETEX a", ""),
    ("GETDEL a", "g:del:a"),
    ("GET a", "m:keymiss:a"),
    ("GETDEL a", "m:keymiss:a"),
    ("GET b", ""),
    ("SET b 2 GET", "$:set:b"),
    ("DELIFEQ b 2", "g:del:b"),
    ("MGET none b c", "m:keymiss:none m:keymiss:b"),
    (
        "MSETEX 1 both 1 EX 100",
        "n:new:both $:set:both g:expire:both",
    ),
];

const KEYS: &[(&str, &str)] = &[
    ("SET a 1", "n:new:a $:set:a"),
    ("EXPIRE a 100", "g:expire:a"),
    ("PEXPIRE a 100000 NX", ""),
    ("PERSIST a", "g:persist:a"),
    ("PERSIST a", ""),
    ("PEXPIREAT a 1", "x:expired:a"),
    ("EXPIRE a 100", ""),
    ("MSET a 1 b 2", "n:new:a $:set:a n:new:b $:set:b"),
    ("RENAME a c", "n:new:c g:rename_from:a g:rename_to:c"),
    ("RENAME c b", "n:new:b g:rename_from:c g:rename_to:b"),
    ("RENAMENX b b", ""),
    ("COPY b d", "n:new:d g:copy_to:d"),
    ("COPY b d", ""),
    ("COPY b d REPLACE", "n:new:d g:copy_to:d"),
    ("MOVE b 1", "n:new:b g:move_from:b g:move_to:b"),
    ("TOUCH d", ""),
    ("DEL d x", "g:del:d"),
    ("SET d 1", "n:new:d $:set:d"),
    ("UNLINK d", "g:del:d"),
    ("RPUSH list 3 1 2", "n:new:list l:rpush:list"),
    ("SORT list STORE sorted", "n:new:sorted l:sortstore:sorted"),
    ("SORT none STORE sorted", "m:keymiss:none g:del:sorted"),
    ("TTL none", "m:keymiss:none"),
    ("EXISTS none list", "m:keymiss:none"),
    ("TYPE none", "m:keymiss:none"),
    ("FLUSHALL", ""),
];

const LISTS: &[(&str, &str)] = &[
    ("LPUSH a 1 2 3", "n:new:a l:lpush:a"),
    ("RPUSH a 4", "l:rpush:a"),
    ("LPUSHX none 1", ""),
    ("RPUSHX a 5", "l:rpush:a"),
    ("LPUSHX a 5", "l:lpush:a"),
    ("LINSERT a BEFORE 1 0", "l:linsert:a"),
    ("LINSERT a BEFORE 9 0", ""),
    ("LSET a 0 7", "l:lset:a"),
    ("LREM a 1 7", "l:lrem:a"),
    ("LREM a 1 9", ""),
    ("LTRIM a 0 3", "l:ltrim:a"),
    ("LPOP a", "l:lpop:a"),
    ("RPOP a", "l:rpop:a"),
    ("LMOVE a b LEFT RIGHT", "n:new:b l:rpush:b l:lpop:a"),
    ("RPOPLPUSH a b", "l:lpush:b l:rpop:a g:del:a"),
    ("LMPOP 1 b LEFT COUNT 1", "l:lpop:b"),
    ("BLPOP b 0", "l:lpop:b g:del:b"),
    ("RPUSH b 1 2 3", "n:new:b l:rpush:b"),
    ("LMOVE b b LEFT RIGHT", "l:rpush:b l:lpop:b"),
    ("LMPOP 2 none b RIGHT", "l:rpop:b"),
    ("DEL b", "g:del:b"),
    ("RPUSH a 1 2", "n:new:a l:rpush:a"),
    ("BRPOP a 0", "l:rpop:a"),
    ("LTRIM a 5 6", "l:ltrim:a g:del:a"),
    ("RPUSH a 1", "n:new:a l:rpush:a"),
    ("LREM a 0 1", "l:lrem:a g:del:a"),
    ("LPOP a", ""),
];

const SETS: &[(&str, &str)] = &[
    ("SADD a 1 2 3", "n:new:a s:sadd:a"),
    ("SADD a 1", ""),
    ("SREM a 1", "s:srem:a"),
    ("SREM a 1", ""),
    ("SMOVE a b 2", "s:srem:a n:new:b s:sadd:b"),
    ("SPOP a", "s:spop:a g:del:a"),
    ("SADD a 2 3", "n:new:a s:sadd:a"),
    ("SINTERSTORE c a b", "n:new:c s:sinterstore:c"),
    ("SUNIONSTORE c a b", "s:sunionstore:c"),
    ("SDIFFSTORE c a b", "s:sdiffstore:c"),
    ("SDIFFSTORE c a a", "g:del:c"),
    ("SREM b 2", "s:srem:b g:del:b"),
    ("SADD b 9", "n:new:b s:sadd:b"),
    ("SMOVE b a 9", "s:srem:b g:del:b s:sadd:a"),
];

const SORTED_SETS: &[(&str, &str)] = &[
    ("ZADD a 1 x 2 y 3 z 4 v 5 w", "n:new:a z:zadd:a"),
    ("ZADD a 1 x", ""),
    ("ZADD a 2 x", "z:zadd:a"),
    ("ZADD a INCR 1 x", "z:zincr:a"),
    ("ZINCRBY a 1 x", "z:zincr:a"),
    ("ZREM a x", "z:zrem:a"),
    ("ZREM a x", ""),
    ("ZPOPMIN a", "z:zpopmin:a"),
    ("ZPOPMAX a", "z:zpopmax:a"),
    ("ZRANGESTORE b a 0 -1", "n:new:b z:zrangestore:b"),
    ("ZUNIONSTORE b 1 a", "z:zunionstore:b"),
    ("ZINTERSTORE b 1 a", "z:zinterstore:b"),
    ("ZDIFFSTORE b 1 a", "z:zdiffstore:b"),
    ("ZDIFFSTORE b 2 a a", "g:del:b"),
    ("ZREMRANGEBYRANK a 0 0", "z:zremrangebyrank:a"),
    ("ZREMRANGEBYSCORE a 0 9", "z:zremrangebyscore:a g:del:a"),
    ("ZADD a 0 x 0 y", "n:new:a z:zadd:a"),
    ("ZREMRANGEBYLEX a [x [x", "z:zremrangebylex:a"),
    ("ZMPOP 1 a MIN", "z:zpopmin:a g:del:a"),
    ("GEOADD places 1 1 x", "n:new:places z:zadd:places"),
    (
        "GEOSEARCHSTORE near places FROMMEMBER x BYRADIUS 1 km",
        "n:new:near z:geosearchstore:near",
    ),
    (
        "GEORADIUS places 1 1 9 km STORE near",
        "z:georadiusstore:near",
    ),
    ("BZPOPMAX near 0", "z:zpopmax:near g:del:near"),
    ("ZADD a 1 incr 2 y", "n:new:a z:zadd:a"),
    ("ZMPOP 1 a MAX", "z:zpopmax:a"),
];

const HASHES: &[(&str, &str)] = &[
    ("HSET a x 1 y 2", "n:new:a h:hset:a"),
    ("HSET a x 1", "h:hset:a"),
    ("HMSET a x 1", "h:hset:a"),
    ("HSETNX a z 1", "h:hset:a"),
    ("HSETNX a z 1", ""),
    ("HINCRBY a x 1", "h:hincrby:a"),
    ("HINCRBYFLOAT a x 1.5", "h:hincrbyfloat:a"),
    ("HDEL a x", "h:hdel:a"),
    ("HDEL a x", ""),
    ("HEXPIRE a 100 FIELDS 1 y", "h:hexpire:a"),
    ("HPERSIST a FIELDS 1 y", "h:hpersist:a"),
    ("HPERSIST a FIELDS 1 y", ""),
    ("HPEXPIREAT a 1 FIELDS 1 y", "h:hexpired:a"),
    ("HSETEX a EX 100 FIELDS 1 v 1", "h:hset:a h:hexpire:a"),
    ("HGETEX a PERSIST FIELDS 1 v", "h:hpersist:a"),
    ("HGETDEL a FIELDS 1 v", "h:hdel:a"),
    ("HDEL a z", "h:hdel:a g:del:a"),
];

const STREAMS: &[(&str, &str)] = &[
    ("XADD a 1-1 f 1", "n:new:a t:xadd:a"),
    ("XADD a MAXLEN 1 1-2 f 1", "t:xadd:a t:xtrim:a"),
    ("XADD a 1-3 f 1", "t:xadd:a"),
    ("XGROUP CREATE a g 0", "t:xgroup-create:a"),
    ("XGROUP CREATECONSUMER a g one", "t:xgroup-createconsumer:a"),
    (
        "XREADGROUP GROUP g two COUNT 1 STREAMS a >",
        "t:xgroup-createconsumer:a",
    ),
    ("XACK a g 1-2", ""),
    ("XGROUP SETID a g 0", "t:xgroup-setid:a"),
    ("XGROUP DELCONSUMER a g two", "t:xgroup-delconsumer:a"),
    ("XGROUP DESTROY a g", "t:xgroup-destroy:a"),
    ("XSETID a 9-9", "t:xsetid:a"),
    ("XDEL a 1-2", "t:xdel:a"),
    ("XDEL a 1-2", ""),
    ("XTRIM a MAXLEN 0", "t:xtrim:a"),
    ("XTRIM a MAXLEN 0", ""),
];

const PATHS: &[(&str, &str)] = &[
    ("PHSET a x FIELDS 1 f 1", "n:new:a p:phset:a"),
    ("PHSET a x FIELDS 1 f 1", "p:phset:a"),
    ("PHMSET a x FIELDS 1 f 1 y FIELDS 1 g 2", "p:phmset:a"),
    ("PHDEL a x f", "p:phdel:a"),
    ("PHDEL a x f", ""),
    ("PHPATHDEL a y", "p:phpathdel:a g:del:a"),
];

const TOGETHER: &[(&str, &str)] = &[
    (
        "EVAL redis.call('set',KEYS[1],1)redis.call('del',KEYS[1]) 1 a",
        "n:new:a $:set:a g:del:a",
    ),
    (
        "MULTI;SET a 1;LPUSH b 1;EXEC",
        "n:new:a $:set:a n:new:b l:lpush:b",
    ),
    ("SET b text", "$:set:b"),
    ("SADD b x", ""),
    ("SWAPDB 0 1", ""),
    ("FLUSHDB", ""),
];

fn receive(connection: &mut Connection) -> [String; 2] {
    let mut read = |length: Option<usize>| {
        let mut text = match length {
            Some(length) => connection.receive_exactly_within(length + 2, PATIENCE),
            None => connection.receive_exactly_within(1, PATIENCE),
        };
        while length.is_none() && !text.ends_with(b"\r\n") {
            text.extend(connection.receive_exactly(1));
        }
        String::from_utf8(text).unwrap().trim_end().to_string()
    };
    assert_eq!(read(None), "*4");
    let words = [(); 4].map(|()| {
        let length = read(None)[1..].parse().unwrap();
        read(Some(length))
    });
    let [_, _, channel, text] = words;
    [channel, text]
}

fn listen(server: &OwnServer) -> Connection {
    let mut listener = server.connect("listener: ");
    listener.send(&request(&[b"PSUBSCRIBE", b"*"]));
    listener.expect_reply(b"*3\r\n$10\r\npsubscribe\r\n$1\r\n*\r\n:1\r\n");
    listener
}

fn receive_to_fence(client: &mut Connection, listener: &mut Connection) -> Vec<[String; 2]> {
    client.send(&request(&[b"PUBLISH", FENCE.as_bytes(), b""]));
    let messages = std::iter::from_fn(|| Some(receive(listener)));
    messages
        .take_while(|[channel, _]| channel != FENCE)
        .collect()
}

fn split(line: &str) -> Vec<&[u8]> {
    line.split(' ')
        .map(|word| word.trim_matches('"').as_bytes())
        .collect()
}

fn send(client: &mut Connection, line: &str) {
    let lines = line.split(';').map(|line| request(&split(line)));
    client.send(&lines.collect::<Vec<_>>().concat());
}

fn set(client: &mut Connection, letters: &str) {
    run(client, &format!("CONFIG SET {SETTING} {letters}"), OK);
}

fn check(lines: &[(&str, &str)]) {
    let server = start_server();
    let mut client = server.connect("client: ");
    let mut listener = listen(&server);
    set(&mut client, "AnmKE");
    let mut wrong = Vec::new();
    for (line, expected) in lines {
        send(&mut client, line);
        let mut received = Vec::new();
        for [channel, text] in receive_to_fence(&mut client, &mut listener) {
            let (start, name) = channel.split_once("__:").unwrap();
            let database = start.split_once('@').unwrap().1;
            received.push(if start.starts_with("__keyspace") {
                format!("space:{text}:{name}@{database}")
            } else {
                format!("event:{name}:{text}@{database}")
            });
        }
        let expected = expected.split_ascii_whitespace().flat_map(|event| {
            let event = event.split_once(':').unwrap().1;
            let is_moved = line.starts_with("MOVE") && !event.starts_with("move_from");
            let database = u8::from(is_moved);
            ["space", "event"].map(|kind| format!("{kind}:{event}@{database}"))
        });
        let expected: Vec<_> = expected.collect();
        if received != expected {
            wrong.push(format!("{line}\n  {received:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn events_of_strings() {
    check(STRINGS);
}

#[test]
fn events_of_keys() {
    check(KEYS);
}

#[test]
fn events_of_lists() {
    check(LISTS);
}

#[test]
fn events_of_sets() {
    check(SETS);
}

#[test]
fn events_of_sorted_sets() {
    check(SORTED_SETS);
}

#[test]
fn events_of_hashes() {
    check(HASHES);
}

#[test]
fn events_of_streams() {
    check(STREAMS);
}

#[test]
fn events_of_path_hashes() {
    check(PATHS);
}

#[test]
fn events_of_scripts_and_transactions() {
    check(TOGETHER);
}

#[test]
fn each_letter_chooses_its_events() {
    let all = [
        STRINGS,
        KEYS,
        LISTS,
        SETS,
        SORTED_SETS,
        HASHES,
        STREAMS,
        PATHS,
        TOGETHER,
    ];
    for letter in "$glshztxnmp".chars() {
        let server = start_server();
        let [mut client, mut cleaner] = ["client: ", "cleaner: "].map(|name| server.connect(name));
        let mut listener = listen(&server);
        set(&mut client, &format!("E{letter}"));
        for lines in all {
            run(&mut cleaner, "FLUSHALL", OK);
            for (line, expected) in lines {
                send(&mut client, line);
                let received = receive_to_fence(&mut client, &mut listener);
                let received: Vec<_> = received.iter().map(|[_, key]| &**key).collect();
                let expected = expected.split_ascii_whitespace();
                let expected = expected.filter(|event| event.starts_with(letter));
                let expected = expected.map(|event| event.rsplit_once(':').unwrap().1);
                assert_eq!(received, expected.collect::<Vec<_>>(), "{letter}: {line}");
            }
        }
    }
}

#[test]
fn nothing_is_sent_at_the_start_or_without_a_kind_of_channel() {
    let server = start_server();
    let mut client = server.connect("client: ");
    let mut listener = listen(&server);
    run(&mut client, "SET key value", OK);
    for letters in ["A", "K", "E", "\"\""] {
        run(&mut client, "CONFIG SET notify-keyspace-events KEA", OK);
        let words = split(letters);
        client.send(&request(&[b"CONFIG", b"SET", SETTING.as_bytes(), words[0]]));
        client.expect_reply(OK);
        run(&mut client, "SET key value", OK);
    }
    assert!(receive_to_fence(&mut client, &mut listener).is_empty());
}

#[test]
fn the_setting_is_shown_in_one_order() {
    let server = start_server();
    let mut client = server.connect("client: ");
    let shown = [
        ("gKE", "gKE"),
        ("$lshzxeKE", "$lshzxeKE"),
        ("KA", "AK"),
        ("EA", "AE"),
        ("KEAn", "AnKE"),
        ("KEAnm", "AnKEm"),
        ("KEg$lshzxetdp", "AKE"),
        ("tKm", "tKm"),
    ];
    for (given, expected) in shown {
        set(&mut client, given);
        let words = [SETTING, expected].map(|word| bulk(word.as_bytes()));
        let reply = [b"*2\r\n".to_vec(), words.concat()].concat();
        run(&mut client, &format!("CONFIG GET {SETTING}"), &reply);
    }
    client.send(&request(&[b"CONFIG", b"SET", SETTING.as_bytes(), b"Ky"]));
    client.expect_reply(
        b"-ERR CONFIG SET failed (possibly related to argument 'notify-keyspace-events') - \
          Invalid event class character. Use 'Ag$lshzxeKEtmdnp'.\r\n",
    );
}

#[test]
fn keys_that_end_by_themselves() {
    let server = start_server();
    let mut client = server.connect("client: ");
    let mut listener = listen(&server);
    set(&mut client, "Ex");
    run(&mut client, "SELECT 3", OK);
    for number in 0..100 {
        run(&mut client, &format!("SET {number} value PX 50"), OK);
    }
    let ended = (0..100).map(|_| receive(&mut listener));
    let mut ended: Vec<_> = ended
        .map(|[channel, key]| {
            assert_eq!(channel, "__keyevent@3__:expired");
            key.parse::<u8>().unwrap()
        })
        .collect();
    ended.sort_unstable();
    assert_eq!(ended, (0..100).collect::<Vec<_>>());
    assert!(receive_to_fence(&mut client, &mut listener).is_empty());
}

#[test]
fn restored_and_evicted_keys() {
    let server = start_server();
    let mut client = server.connect("client: ");
    let mut listener = listen(&server);
    run(&mut client, "SET key value", OK);
    client.send(&request(&[b"DUMP", b"key"]));
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(client.receive_exactly_within(1, PATIENCE));
    }
    let length = str::from_utf8(&length[1..]).unwrap().trim_end();
    let mut dump = client.receive_exactly(length.parse::<usize>().unwrap() + 2);
    dump.truncate(dump.len() - 2);
    set(&mut client, "EA");
    client.send(&request(&[b"RESTORE", b"key", b"0", &dump, b"REPLACE"]));
    client.expect_reply(OK);
    let [channel, key] = receive(&mut listener);
    assert_eq!([&*channel, &*key], ["__keyevent@0__:restore", "key"]);
    run(
        &mut client,
        "CONFIG SET maxmemory-policy allkeys-random",
        OK,
    );
    run(&mut client, "CONFIG SET maxmemory 1", OK);
    client.send(&request(&[b"SET", b"other", b"value"]));
    let [channel, key] = receive(&mut listener);
    assert_eq!([&*channel, &*key], ["__keyevent@0__:evicted", "key"]);
}

#[test]
fn a_waiting_client_that_gets_a_value() {
    let server = start_server();
    let [mut client, mut waiting] = ["client: ", "waiting: "].map(|name| server.connect(name));
    let mut listener = listen(&server);
    set(&mut client, "EA");
    waiting.send(&request(&[b"BLPOP", b"list", b"0"]));
    let deadline = Instant::now() + PATIENCE;
    loop {
        client.send(&request(&[b"INFO", b"clients"]));
        let (text, _) = client.receive_for(Duration::from_millis(50));
        if String::from_utf8_lossy(&text).contains("blocked_clients:1") {
            break;
        }
        assert!(Instant::now() < deadline, "the client does not wait");
        sleep(PAUSE);
    }
    run(&mut client, "RPUSH list value", b":1\r\n");
    waiting.expect_reply(b"*2\r\n$4\r\nlist\r\n$5\r\nvalue\r\n");
    let received = receive_to_fence(&mut client, &mut listener);
    let received: Vec<_> = received.iter().map(|[channel, _]| &**channel).collect();
    let expected = ["rpush", "lpop", "del"].map(|name| format!("__keyevent@0__:{name}"));
    assert_eq!(received, expected);
}
