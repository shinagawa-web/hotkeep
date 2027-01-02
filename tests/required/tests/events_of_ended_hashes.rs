use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, OwnServer, request, run, start_server_with};

const ENDED: Duration = Duration::from_millis(10);
const PATIENCE: Duration = Duration::from_secs(10);
const DEBUG: [&str; 2] = ["--enable-debug-command", "yes"];
const FENCE: &str = "fence";
const SIZES: [usize; 2] = [3, 600];

// Commands on the hash h, whose fields a, b and c have ended, and the events of h and others.
const WRITES: &[(&str, &str)] = &[
    ("HSET h a 1", "hexpired:h hset:h"),
    ("HSET h a 1 b 2", "hexpired:h hset:h"),
    ("HSET h new 1 a 2", "hexpired:h hset:h"),
    ("HSET h new 1", "hset:h"),
    ("HSET h a 1;HSET h a 2", "hexpired:h hset:h hset:h"),
    ("HMSET h a 1", "hexpired:h hset:h"),
    ("HSETNX h a 1", "hexpired:h hset:h"),
    ("HINCRBY h a 1", "hexpired:h hincrby:h"),
    ("HINCRBY h a x", ""),
    ("HINCRBYFLOAT h a 1", "hexpired:h hincrbyfloat:h"),
    ("HSETEX h FIELDS 1 a 1", "hexpired:h hset:h"),
    ("HSETEX h KEEPTTL FIELDS 1 a 1", "hexpired:h hset:h"),
    (
        "HSETEX h EX 100 FIELDS 2 a 1 b 2",
        "hexpired:h hset:h hexpire:h",
    ),
    (
        "HSETEX h FNX EX 100 FIELDS 1 a 1",
        "hexpired:h hset:h hexpire:h",
    ),
    ("HSETEX h FXX EX 100 FIELDS 1 a 1", ""),
    (
        "HSETEX h PXAT 1 FIELDS 1 new 1",
        "hset:h hexpire:h hexpired:h",
    ),
    (
        "HSETEX h PXAT 1 FIELDS 1 a 1",
        "hset:h hexpire:h hexpired:h",
    ),
    ("HDEL h a", ""),
    ("HGETDEL h FIELDS 1 a", ""),
    ("HGETEX h EX 100 FIELDS 1 a", ""),
    ("HPERSIST h FIELDS 1 a", ""),
    ("HEXPIRE h 100 FIELDS 1 a", ""),
    ("EXPIRE h 100", "expire:h"),
    (
        "MULTI;HSET h a 1;HSET h b 1;EXEC",
        "hexpired:h hset:h hexpired:h hset:h",
    ),
    (
        "EVAL redis.call('hset',KEYS[1],'a',1)redis.call('del',KEYS[1]) 1 h",
        "hexpired:h hset:h del:h",
    ),
];

const REMOVALS: &[(&str, &str)] = &[
    ("DEL h", "del:h"),
    ("UNLINK h", "del:h"),
    ("SET h text", "set:h"),
    ("GETDEL h", ""),
    ("EXPIRE h -1", "expired:h"),
    ("RENAME h o", "new:o rename_from:h rename_to:o"),
    ("RENAMENX h o", "new:o rename_from:h rename_to:o"),
    (
        "SET o 1;RENAME o h",
        "new:o set:o new:h rename_from:o rename_to:h",
    ),
    ("COPY h o", "new:o copy_to:o"),
    ("SET o 1;COPY o h REPLACE", "new:o set:o new:h copy_to:h"),
    ("MOVE h 1", "new:h move_from:h move_to:h"),
    ("SORT none STORE h", "keymiss:none del:h"),
    ("RPUSH o 1;SORT o STORE h", "new:o rpush:o sortstore:h"),
    ("SUNIONSTORE h none", "keymiss:none del:h"),
    ("SADD o 1;SUNIONSTORE h o", "new:o sadd:o sunionstore:h"),
    ("RESTORE h 1 {} REPLACE ABSTTL", "del:h"),
    ("RESTORE h 0 {} REPLACE", "new:h restore:h"),
    ("MULTI;DEL h;SET h 1;EXEC", "del:h new:h set:h"),
    ("EVAL redis.call('del',KEYS[1]) 1 h", "del:h"),
    ("FLUSHDB", ""),
];

fn receive(connection: &mut Connection) -> [String; 2] {
    let mut read = |length: Option<usize>| {
        let mut text = connection.receive_exactly_within(length.map_or(1, |all| all + 2), PATIENCE);
        while !text.ends_with(b"\r\n") {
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

fn start() -> (OwnServer, [Connection; 2]) {
    let server = start_server_with(&DEBUG, &[]);
    let [mut client, mut listener] = ["client: ", "listener: "].map(|name| server.connect(name));
    run(&mut client, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    listener.send(&request(&[b"PSUBSCRIBE", b"*"]));
    listener.expect_reply(b"*3\r\n$10\r\npsubscribe\r\n$1\r\n*\r\n:1\r\n");
    (server, [client, listener])
}

fn dump(client: &mut Connection) -> Vec<u8> {
    run(client, "SET text 1", OK);
    client.send(&request(&[b"DUMP", b"text"]));
    let mut start = client.receive_exactly(1);
    while !start.ends_with(b"\r\n") {
        start.extend(client.receive_exactly(1));
    }
    let length = String::from_utf8_lossy(&start[1..start.len() - 2]).parse::<usize>();
    let mut text = client.receive_exactly(length.unwrap() + 2);
    text.truncate(text.len() - 2);
    text
}

fn add_hash(client: &mut Connection, size: usize, ended: usize) {
    let names = ["a", "b", "c"].map(String::from).into_iter();
    let names = names.chain((3..size).map(|number| number.to_string()));
    let names: Vec<_> = names.collect();
    let pairs = names.iter().flat_map(|name| [name.as_bytes(), b"1"]);
    let words: Vec<_> = [&b"HSET"[..], b"h"].into_iter().chain(pairs).collect();
    client.send(&request(&words));
    client.expect_reply(format!(":{size}\r\n").as_bytes());
    let count = ended.to_string();
    let start = [b"HPEXPIRE", &b"h"[..], b"1", b"FIELDS", count.as_bytes()];
    let fields = names[..ended].iter().map(|name| name.as_bytes());
    client.send(&request(
        &start.into_iter().chain(fields).collect::<Vec<_>>(),
    ));
    client.expect_reply(format!("*{ended}\r\n{}", ":1\r\n".repeat(ended)).as_bytes());
    sleep(ENDED);
}

fn listen_to(client: &mut Connection, letters: &str) {
    let words = ["CONFIG", "SET", "notify-keyspace-events", letters];
    client.send(&request(&words.map(str::as_bytes)));
    client.expect_reply(OK);
}

fn send(client: &mut Connection, line: &str, dump: &[u8]) {
    for line in line.split(';') {
        let words = line.split(' ').map(|word| match word {
            "{}" => dump,
            _ => word.as_bytes(),
        });
        client.send(&request(&words.collect::<Vec<_>>()));
    }
}

fn receive_to_fence(client: &mut Connection, listener: &mut Connection) -> String {
    client.send(&request(&[b"PUBLISH", FENCE.as_bytes(), b""]));
    let messages = std::iter::from_fn(|| Some(receive(listener)));
    let messages = messages.take_while(|[channel, _]| channel != FENCE);
    let events = messages.map(|[channel, key]| {
        let (_, event) = channel.split_once("__:").unwrap();
        format!("{event}:{key}")
    });
    events.collect::<Vec<_>>().join(" ")
}

fn check(lines: &[(&str, &str)], size: usize, ended: usize) {
    let (server, [mut client, mut listener]) = start();
    let dump = dump(&mut client);
    let mut wrong = Vec::new();
    for (line, expected) in lines {
        listen_to(&mut client, "");
        run(&mut client, "FLUSHALL", OK);
        add_hash(&mut client, size, ended);
        listen_to(&mut client, "AEnm");
        send(&mut client, line, &dump);
        let received = receive_to_fence(&mut client, &mut listener);
        if received != *expected {
            wrong.push(format!("{line}: {received}"));
        }
        client = server.connect("client: ");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn writes_to_hashes_whose_fields_have_all_ended() {
    SIZES.iter().for_each(|size| check(WRITES, *size, *size));
}

#[test]
fn removals_of_hashes_whose_fields_have_all_ended() {
    SIZES.iter().for_each(|size| check(REMOVALS, *size, *size));
}

#[test]
fn hashes_of_which_some_fields_have_ended() {
    for lines in [WRITES, REMOVALS] {
        check(lines, 4, 3);
    }
}

#[test]
fn a_new_time_of_a_field_that_is_written_twice_is_no_end() {
    let lines = [
        ("HSETEX o EX 100 FIELDS 2 a 1 a 2", "new:o hset:o hexpire:o"),
        (
            "HSET o x 1;HSETEX o EX 100 FIELDS 2 a 1 a 2",
            "new:o hset:o hset:o hexpire:o",
        ),
    ];
    check(&lines, 3, 3);
}

#[test]
fn a_restored_key_is_new_and_one_from_the_past_is_deleted() {
    let lines = [
        (
            "SET o 1;RESTORE o 0 {} REPLACE",
            "new:o set:o new:o restore:o",
        ),
        ("SET o 1;RESTORE o 1 {} REPLACE ABSTTL", "new:o set:o del:o"),
        ("RESTORE o 1 {} ABSTTL", ""),
    ];
    check(&lines, 3, 3);
}

#[test]
fn hashes_that_are_removed_in_the_background() {
    for (ended, expected) in [(3, &["hexpired", "del"][..]), (2, &["hexpired"])] {
        let (_server, [mut client, mut listener]) = start();
        add_hash(&mut client, 3, ended);
        listen_to(&mut client, "AEnm");
        run(&mut client, "DEBUG SET-ACTIVE-EXPIRE 1", OK);
        for event in expected {
            let channel = format!("__keyevent@0__:{event}");
            assert_eq!(receive(&mut listener), [channel, "h".to_string()]);
        }
        assert_eq!(receive_to_fence(&mut client, &mut listener), "");
    }
}
