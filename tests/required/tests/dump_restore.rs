use std::thread::sleep;
use std::time::Duration;
use support::{
    Connection, MISSING, OK, array, bulk, check, exchange, expect_list, expect_seconds_left,
    expect_set, get, hgetall, on_connection, on_connections, request, run, set,
};

const BUSY: &[u8] = b"-BUSYKEY Target key name already exists.\r\n";
const DAMAGED: &[u8] = b"-ERR DUMP payload version or checksum are wrong\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const PONG: &[u8] = b"+PONG\r\n";
const FAR: &str = "4000000000000";

fn receive_reply(connection: &mut Connection) -> Vec<u8> {
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let number = str::from_utf8(&reply[1..reply.len() - 2]).unwrap_or_default();
    let number = number.parse().unwrap_or(-1);
    match reply[0] {
        b'$' if number >= 0 => reply.extend(connection.receive_exactly(number as usize + 2)),
        b'*' => (0..number).for_each(|_| reply.extend(receive_reply(connection))),
        _ => {}
    }
    reply
}

fn ask(connection: &mut Connection, line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    receive_reply(connection)
}

fn dump(connection: &mut Connection, key: &str) -> Vec<u8> {
    let reply = ask(connection, &format!("DUMP {key}"));
    assert_eq!(reply[0], b'$', "DUMP {key}: {}", reply.escape_ascii());
    assert_ne!(reply, MISSING, "DUMP {key}");
    let start = reply.iter().position(|byte| *byte == b'\n').unwrap() + 1;
    reply[start..reply.len() - 2].to_vec()
}

fn restore(connection: &mut Connection, key: &str, dumped: &[u8], options: &str, reply: &[u8]) {
    println!("RESTORE {key} {options}");
    let mut words = options.split(' ').map(str::as_bytes);
    let time = words.next().unwrap();
    let words: Vec<_> = [b"RESTORE", key.as_bytes(), time, dumped]
        .into_iter()
        .chain(words)
        .collect();
    exchange(connection, &request(&words), reply);
}

fn copy(connection: &mut Connection, key: &str) -> String {
    let copy = format!("{key}:copy");
    let dumped = dump(connection, key);
    restore(connection, &copy, &dumped, "0", OK);
    let kind = ask(connection, &format!("TYPE {key}"));
    run(connection, &format!("TYPE {copy}"), &kind);
    run(connection, &format!("PTTL {copy}"), b":-1\r\n");
    copy
}

fn add(connection: &mut Connection, command: &str, key: &str, values: &[Vec<u8>], count: usize) {
    let mut words = vec![command.as_bytes(), key.as_bytes()];
    words.extend(values.iter().map(Vec::as_slice));
    let reply = format!(":{count}\r\n");
    exchange(connection, &request(&words), reply.as_bytes());
}

fn some_values() -> Vec<Vec<u8>> {
    let mut values: Vec<Vec<u8>> = ["", "a", "0", "-1", "127", "70000", "007", "1.5"]
        .map(|text| text.as_bytes().to_vec())
        .into();
    values.push(i64::MIN.to_string().into_bytes());
    values.push(i64::MAX.to_string().into_bytes());
    values.push((0..=255).collect());
    values.push(vec![b'x'; 20_000]);
    values
}

fn many_values(start: &str) -> Vec<Vec<u8>> {
    (0..1500)
        .map(|number| format!("{start}{number}").into_bytes())
        .collect()
}

fn expect_same(connection: &mut Connection, line: &str, key: &str) {
    let original = ask(connection, &line.replace("KEY", key));
    assert_ne!(original[0], b'-', "{line}: {}", original.escape_ascii());
    let copy = line.replace("KEY", &format!("{key}:copy"));
    run(connection, &copy, &original);
}

#[test]
fn texts_are_restored() {
    on_connection(|connection| {
        let mut values = some_values();
        values.push(vec![b'z'; 1024 * 1024]);
        values.push(
            (0..1024 * 1024u32)
                .map(|n| (n.wrapping_mul(n) >> 7) as u8)
                .collect(),
        );
        for (number, value) in values.iter().enumerate() {
            let key = format!("text:{number}");
            set(connection, key.as_bytes(), value);
            let copy = copy(connection, &key);
            get(connection, copy.as_bytes(), &bulk(value));
            get(connection, key.as_bytes(), &bulk(value));
        }
        run(connection, "INCR text:4:copy", b":128\r\n");
        run(connection, "APPEND text:1:copy b", b":2\r\n");
        get(connection, b"text:1", &bulk(b"a"));
    });
}

#[test]
fn lists_keep_their_order() {
    on_connection(|connection| {
        let same = vec![b"same".to_vec(); 3];
        let lists = [some_values(), many_values(""), many_values("text "), same];
        for (number, values) in lists.iter().enumerate() {
            let key = format!("list:{number}");
            add(connection, "RPUSH", &key, values, values.len());
            let copy = copy(connection, &key);
            expect_list(connection, copy.as_bytes(), values);
        }
        run(connection, "LPUSH list:1:copy first", b":1501\r\n");
        run(connection, "RPOP list:1:copy", &bulk(b"1499"));
        run(connection, "LLEN list:1", b":1500\r\n");
    });
}

#[test]
fn sets_are_restored() {
    on_connection(|connection| {
        let numbers = vec![b"1".to_vec(), b"-70000".to_vec(), b"5000000000".to_vec()];
        let sets = [
            some_values(),
            many_values(""),
            many_values("text "),
            numbers,
        ];
        for (number, values) in sets.iter().enumerate() {
            let key = format!("set:{number}");
            add(connection, "SADD", &key, values, values.len());
            let copy = copy(connection, &key);
            expect_set(connection, copy.as_bytes(), values);
        }
        run(connection, "SADD set:3:copy text 1", b":1\r\n");
        run(connection, "SISMEMBER set:3:copy 5000000000", b":1\r\n");
        run(connection, "SCARD set:3", b":3\r\n");
    });
}

#[test]
fn hashes_are_restored() {
    on_connection(|connection| {
        let hashes = [some_values(), many_values(""), many_values("text ")];
        for (number, values) in hashes.iter().enumerate() {
            let key = format!("hash:{number}");
            let fields: Vec<_> = values.iter().zip(values.iter().rev()).collect();
            let words: Vec<_> = fields
                .iter()
                .flat_map(|(field, value)| [field.to_vec(), value.to_vec()])
                .collect();
            add(connection, "HSET", &key, &words, fields.len());
            let copy = copy(connection, &key);
            hgetall(connection, copy.as_bytes(), &fields);
        }
        run(connection, "HINCRBY hash:1:copy 0 1", b":1500\r\n");
        run(connection, "HGET hash:1 0", &bulk(b"1499"));
    });
}

#[test]
fn fields_keep_their_expiry() {
    on_connection(|connection| {
        for (key, count) in [("fields:few", 4), ("fields:many", 1500)] {
            let words: Vec<_> = many_values("")
                .into_iter()
                .take(count)
                .flat_map(|field| [field.clone(), field])
                .collect();
            add(connection, "HSET", key, &words, count);
            let line = format!("HPEXPIREAT {key} {FAR} FIELDS 2 1 3");
            run(connection, &line, b"*2\r\n:1\r\n:1\r\n");
            let copy = copy(connection, key);
            let fields: Vec<_> = words.chunks(2).map(|pair| (&pair[0], &pair[1])).collect();
            hgetall(connection, copy.as_bytes(), &fields);
            let times = format!("*4\r\n:-1\r\n:{FAR}\r\n:-1\r\n:{FAR}\r\n");
            let line = format!("HPEXPIRETIME {copy} FIELDS 4 0 1 2 3");
            run(connection, &line, times.as_bytes());
        }
        run(connection, "HSET fields:short a 1 b 2", b":2\r\n");
        let line = "HPEXPIRE fields:short 500 FIELDS 1 a";
        run(connection, line, b"*1\r\n:1\r\n");
        copy(connection, "fields:short");
        sleep(Duration::from_millis(550));
        hgetall(connection, b"fields:short:copy", &[("b", "2")]);
    });
}

#[test]
fn sorted_sets_keep_order_and_scores() {
    on_connection(|connection| {
        let line = "ZADD sorted:few inf top -inf low 0.1 tenth 3.141592653589793 pi 1e300 huge \
                    5e-324 tiny -17 whole 9007199254740991 exact 1 b 1 a 1 c";
        run(connection, line, b":11\r\n");
        let copied = copy(connection, "sorted:few");
        let order = [
            "low", "whole", "tiny", "tenth", "a", "b", "c", "pi", "exact", "huge", "top",
        ];
        run(connection, &format!("ZRANGE {copied} 0 -1"), &array(&order));
        for (member, score) in [
            ("top", "inf"),
            ("low", "-inf"),
            ("tenth", "0.1"),
            ("pi", "3.141592653589793"),
            ("exact", "9007199254740991"),
        ] {
            let line = format!("ZSCORE {copied} {member}");
            run(connection, &line, &bulk(score.as_bytes()));
        }
        let words: Vec<_> = (0..1500u32)
            .flat_map(|number| {
                let score = f64::from(number * 7919 % 1500) / 7.0;
                [score.to_string(), format!("member {number}")].map(String::into_bytes)
            })
            .collect();
        add(connection, "ZADD", "sorted:many", &words, 1500);
        copy(connection, "sorted:many");
        for key in ["sorted:few", "sorted:many"] {
            expect_same(connection, "ZRANGE KEY 0 -1 WITHSCORES", key);
        }
        run(connection, "ZCARD sorted:many:copy", b":1500\r\n");
        run(connection, "ZINCRBY sorted:few:copy 1 whole", &bulk(b"-16"));
        run(connection, "ZSCORE sorted:few whole", &bulk(b"-17"));
    });
}

#[test]
fn bitmaps_counters_and_places_are_restored() {
    on_connection(|connection| {
        run(connection, "SETBIT bitmap 7 1", b":0\r\n");
        run(connection, "SETBIT bitmap 100000 1", b":0\r\n");
        let copied = copy(connection, "bitmap");
        run(connection, &format!("BITCOUNT {copied}"), b":2\r\n");
        run(connection, &format!("GETBIT {copied} 100000"), b":1\r\n");
        run(connection, &format!("STRLEN {copied}"), b":12501\r\n");

        run(connection, "PFADD counter:few a b c", b":1\r\n");
        add(connection, "PFADD", "counter:many", &many_values("v"), 1);
        for key in ["counter:few", "counter:many"] {
            let copied = copy(connection, key);
            expect_same(connection, "PFCOUNT KEY", key);
            expect_same(connection, "GET KEY", key);
            run(connection, &format!("PFMERGE {copied} {key}"), OK);
        }
        run(connection, "PFADD counter:few:copy a b c", b":0\r\n");
        run(connection, "PFCOUNT counter:few:copy", b":3\r\n");

        let line = "GEOADD places 13.361389 38.115556 Palermo 15.087269 37.502669 Catania";
        run(connection, line, b":2\r\n");
        copy(connection, "places");
        expect_same(connection, "GEOPOS KEY Palermo Catania", "places");
        expect_same(connection, "GEODIST KEY Palermo Catania km", "places");
        let line = "GEOSEARCH places:copy FROMLONLAT 15 37 BYRADIUS 100 km";
        run(connection, line, &array(&["Catania"]));
    });
}

#[test]
fn dump_of_a_key_that_is_not_there() {
    on_connection(|connection| {
        run(connection, "DUMP gone", MISSING);
        run(connection, "SET gone value PX 5000000", OK);
        dump(connection, "gone");
        run(connection, "PEXPIRE gone 1", b":1\r\n");
        sleep(Duration::from_millis(20));
        run(connection, "DUMP gone", MISSING);
        run(connection, "EXISTS gone", b":0\r\n");
    });
}

#[test]
fn restore_with_a_time() {
    on_connection(|connection| {
        run(connection, "SET timed value EX 5000", OK);
        copy(connection, "timed");
        expect_seconds_left(connection, "timed", 5000);
        let dumped = dump(connection, "timed");
        restore(connection, "timed:left", &dumped, "7000000", OK);
        expect_seconds_left(connection, "timed:left", 7000);
        let options = format!("{FAR} ABSTTL");
        restore(connection, "timed:until", &dumped, &options, OK);
        let reply = format!(":{FAR}\r\n");
        run(connection, "PEXPIRETIME timed:until", reply.as_bytes());
        restore(connection, "timed:until", &dumped, "0 REPLACE", OK);
        run(connection, "PTTL timed:until", b":-1\r\n");
        restore(connection, "timed:always", &dumped, "0 ABSTTL", OK);
        run(connection, "PTTL timed:always", b":-1\r\n");
        restore(connection, "timed:short", &dumped, "20", OK);
        sleep(Duration::from_millis(40));
        get(connection, b"timed:short", MISSING);
    });
}

#[test]
fn restore_with_a_time_in_the_past() {
    on_connection(|connection| {
        set(connection, b"past", b"value");
        let dumped = dump(connection, "past");
        restore(connection, "past:new", &dumped, "1000 ABSTTL", OK);
        run(connection, "EXISTS past:new", b":0\r\n");
        restore(connection, "past", &dumped, "1000 ABSTTL", BUSY);
        get(connection, b"past", &bulk(b"value"));
        restore(connection, "past", &dumped, "1000 ABSTTL REPLACE", OK);
        run(connection, "EXISTS past", b":0\r\n");
    });
}

#[test]
fn restore_with_idle_time_or_frequency() {
    on_connection(|connection| {
        set(connection, b"idle", b"value");
        let dumped = dump(connection, "idle");
        restore(connection, "idle:long", &dumped, "0 IDLETIME 1000", OK);
        let idle = ask(connection, "OBJECT IDLETIME idle:long");
        let idle = String::from_utf8(idle).unwrap();
        assert!(
            [":1000\r\n", ":1001\r\n"].contains(&idle.as_str()),
            "{idle}"
        );
        get(connection, b"idle:long", &bulk(b"value"));
        for (number, options) in ["0 FREQ 0", "0 FREQ 255", "0 idletime 0", "0 freq 5 absttl"]
            .iter()
            .enumerate()
        {
            let key = format!("idle:{number}");
            restore(connection, &key, &dumped, options, OK);
            get(connection, key.as_bytes(), &bulk(b"value"));
        }
        let idle: &[u8] = b"-ERR Invalid IDLETIME value, must be >= 0\r\n";
        let frequency: &[u8] = b"-ERR Invalid FREQ value, must be >= 0 and <= 255\r\n";
        for (options, error) in [
            ("0 IDLETIME -1", idle),
            ("0 FREQ -1", frequency),
            ("0 FREQ 256", frequency),
            ("0 IDLETIME x", NOT_A_NUMBER),
            ("0 FREQ x", NOT_A_NUMBER),
            ("0 IDLETIME", SYNTAX),
            ("0 FREQ", SYNTAX),
            ("0 IDLETIME 1 FREQ 1", SYNTAX),
            ("0 FREQ 1 IDLETIME 1", SYNTAX),
        ] {
            restore(connection, "idle:wrong", &dumped, options, error);
        }
        run(connection, "EXISTS idle:wrong", b":0\r\n");
    });
}

#[test]
fn restore_over_a_present_key() {
    on_connection(|connection| {
        run(connection, "RPUSH present:list a b", b":2\r\n");
        let dumped = dump(connection, "present:list");
        run(connection, "SET present old EX 5000", OK);
        restore(connection, "present", &dumped, "0", BUSY);
        get(connection, b"present", &bulk(b"old"));
        for options in ["0 REPLACE", "0 replace", "0 REPLACE REPLACE"] {
            restore(connection, "present", &dumped, options, OK);
            expect_list(connection, b"present", &["a", "b"]);
            run(connection, "PTTL present", b":-1\r\n");
            run(connection, "RPUSH present c", b":3\r\n");
        }
        restore(connection, "present:list", &dumped, "0", BUSY);
    });
}

#[test]
fn damaged_bytes_are_refused() {
    on_connection(|connection| {
        for (line, reply) in [
            ("SET damaged:0 value", OK),
            ("RPUSH damaged:1 a 2 c", b":3\r\n"),
            ("SADD damaged:2 a 2 c", b":3\r\n"),
            ("HSET damaged:3 a 1 b 2", b":2\r\n"),
            ("ZADD damaged:4 1.5 a inf b", b":2\r\n"),
        ] {
            run(connection, line, reply);
        }
        set(connection, b"damaged:old", b"old");
        for number in 0..5 {
            let dumped = dump(connection, &format!("damaged:{number}"));
            let cut = (0..dumped.len()).map(|length| dumped[..length].to_vec());
            let changed = (0..dumped.len()).flat_map(|position| {
                [1, 0x80, 0xff].map(|change| {
                    let mut bytes = dumped.clone();
                    bytes[position] ^= change;
                    bytes
                })
            });
            let longer = [&dumped[..], b"x"].concat();
            for bytes in cut.chain(changed).chain([longer, vec![b'x'; 5000]]) {
                let words: [&[u8]; 5] = [b"RESTORE", b"damaged:old", b"0", &bytes, b"REPLACE"];
                exchange(connection, &request(&words), DAMAGED);
            }
        }
        get(connection, b"damaged:old", &bulk(b"old"));
        run(connection, "PING", PONG);
    });
}

#[test]
fn restore_and_watched_keys() {
    on_connections(2, |connections| {
        let [watching, other] = connections else {
            unreachable!()
        };
        set(other, b"watched:from", b"value");
        let dumped = dump(other, "watched:from");
        for (present, options, reply, changes) in [
            (true, "0", BUSY, false),
            (true, "0 REPLACE", OK, true),
            (true, "1000 ABSTTL REPLACE", OK, true),
            (false, "0", OK, true),
            (false, "1000 ABSTTL", OK, false),
        ] {
            run(other, "SET watched old", OK);
            if !present {
                run(other, "DEL watched", b":1\r\n");
            }
            run(watching, "WATCH watched watched:from", OK);
            dump(other, "watched:from");
            restore(other, "watched", &dumped, options, reply);
            run(watching, "MULTI", OK);
            run(watching, "PING", QUEUED);
            let result: &[u8] = if changes {
                b"*-1\r\n"
            } else {
                b"*1\r\n+PONG\r\n"
            };
            run(watching, "EXEC", result);
        }
    });
}

#[test]
fn dump_and_restore_in_a_transaction() {
    on_connection(|connection| {
        set(connection, b"queued", b"value");
        let dumped = dump(connection, "queued");
        run(connection, "MULTI", OK);
        run(connection, "DUMP queued", QUEUED);
        run(connection, "DUMP queued:none", QUEUED);
        restore(connection, "queued:new", &dumped, "0", QUEUED);
        restore(connection, "queued:new", &dumped, "0", QUEUED);
        restore(connection, "queued:bad", b"bad", "0", QUEUED);
        run(connection, "GET queued:new", QUEUED);
        let replies = [
            b"*6\r\n",
            &bulk(&dumped)[..],
            MISSING,
            OK,
            BUSY,
            DAMAGED,
            &bulk(b"value"),
        ];
        run(connection, "EXEC", &replies.concat());
    });
}

#[test]
fn errors_of_dump_and_restore() {
    let dump_count: &[u8] = b"-ERR wrong number of arguments for 'dump' command\r\n";
    let restore_count: &[u8] = b"-ERR wrong number of arguments for 'restore' command\r\n";
    let negative: &[u8] = b"-ERR Invalid TTL value, must be >= 0\r\n";
    check(&[
        ("DUMP", dump_count),
        ("DUMP a b", dump_count),
        ("RESTORE", restore_count),
        ("RESTORE wrong 0", restore_count),
        ("RESTORE wrong x bad", NOT_A_NUMBER),
        ("RESTORE wrong -1 bad", negative),
        ("RESTORE wrong 0 bad", DAMAGED),
        ("RESTORE wrong 0 ", DAMAGED),
        ("RESTORE wrong 0 bad BAD", SYNTAX),
        ("SET wrong value", OK),
        ("RESTORE wrong 0 bad", BUSY),
        ("RESTORE wrong x bad", BUSY),
        ("RESTORE wrong 0 bad BAD", SYNTAX),
        ("RESTORE wrong x bad REPLACE", NOT_A_NUMBER),
        ("RESTORE wrong 0 bad REPLACE", DAMAGED),
        ("GET wrong", b"$5\r\nvalue\r\n"),
    ]);
    on_connection(|connection| {
        set(connection, b"late", b"value");
        let dumped = dump(connection, "late");
        let options = format!("{} REPLACE", i64::MAX);
        let error = b"-ERR invalid expire time in 'restore' command\r\n";
        restore(connection, "late", &dumped, &options, error);
        get(connection, b"late", &bulk(b"value"));
    });
}
