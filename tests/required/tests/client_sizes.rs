use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, array, bulk, on_connection, on_connections, request, run, set};

const LIMIT: Duration = Duration::from_secs(10);
const QUEUED: &[u8] = b"+QUEUED\r\n";
const LONG: usize = 50_000;
const ORDER: [&str; 34] = [
    "id",
    "addr",
    "laddr",
    "fd",
    "name",
    "age",
    "idle",
    "flags",
    "capa",
    "db",
    "sub",
    "psub",
    "ssub",
    "multi",
    "watch",
    "qbuf",
    "qbuf-free",
    "argv-mem",
    "multi-mem",
    "rbs",
    "rbp",
    "obl",
    "oll",
    "omem",
    "tot-mem",
    "events",
    "cmd",
    "user",
    "redir",
    "resp",
    "lib-name",
    "lib-ver",
    "tot-net-in",
    "tot-net-out",
];

fn read_text(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut start = Vec::new();
    while !start.ends_with(b"\r\n") {
        start.extend(connection.receive_exactly(1));
    }
    let start = String::from_utf8(start).unwrap();
    let length = start.strip_prefix('$').map(str::trim_end);
    let length = length.unwrap_or_else(|| panic!("{line} was answered {start:?}"));
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn field<'a>(line: &'a str, name: &str) -> &'a str {
    let mut fields = line.trim_end().split(' ');
    let value = fields.find_map(|field| field.strip_prefix(name)?.strip_prefix('='));
    value.unwrap_or_else(|| panic!("no {name}= in {line:?}"))
}

fn size(line: &str, name: &str) -> usize {
    field(line, name).parse().unwrap()
}

fn id(connection: &mut Connection) -> String {
    let line = read_text(connection, "CLIENT INFO");
    field(&line, "id").into()
}

fn wait_for(asker: &mut Connection, id: &str, is_wanted: impl Fn(&str) -> bool) -> String {
    let deadline = Instant::now() + LIMIT;
    loop {
        let line = read_text(asker, &format!("CLIENT LIST ID {id}"));
        if is_wanted(&line) {
            return line;
        }
        assert!(Instant::now() < deadline, "{line}");
        sleep(Duration::from_millis(10));
    }
}

fn memory(line: &str) -> usize {
    let buffers = ["qbuf", "qbuf-free", "rbs"].map(|name| size(line, name));
    size(line, "tot-mem") - buffers.iter().sum::<usize>()
}

fn own_memory(connection: &mut Connection) -> usize {
    memory(&read_text(connection, "CLIENT INFO"))
}

fn with_other(exchanges: impl FnOnce(&mut Connection, &mut Connection, &str)) {
    on_connections(2, |connections| {
        let [asker, other] = connections else {
            unreachable!()
        };
        let id = id(other);
        exchanges(asker, other, &id);
    });
}

fn unsent(line: &str) -> usize {
    size(line, "obl") + size(line, "omem")
}

#[test]
fn a_client_with_nothing_that_waits() {
    on_connection(|connection| {
        let line = read_text(connection, "CLIENT INFO");
        let names = line.trim_end().split(' ');
        let names: Vec<_> = names
            .map(|field| field.split_once('=').unwrap().0)
            .collect();
        assert_eq!(names[..ORDER.len()], ORDER, "{line}");
        assert_eq!(names[ORDER.len()..], ["tot-cmds"], "{line}");
        for name in ["qbuf", "multi-mem", "obl", "oll", "omem"] {
            assert_eq!(size(&line, name), 0, "{name} in {line}");
        }
        assert_eq!(size(&line, "argv-mem"), "CLIENTINFO".len(), "{line}");
        assert_eq!(field(&line, "events"), "r", "{line}");
        assert_eq!(field(&line, "redir"), "-1", "{line}");
        assert!(own_memory(connection) > 0);
    });
}

#[test]
fn part_of_a_request() {
    with_other(|asker, other, id| {
        let whole = request(&[b"SET", b"client_sizes:part", b"value"]);
        other.send(&whole[..whole.len() - 4]);
        wait_for(asker, id, |line| size(line, "qbuf") > 0);
        other.send(&whole[whole.len() - 4..]);
        other.expect_reply(OK);
        wait_for(asker, id, |line| size(line, "qbuf") == 0);
    });
}

#[test]
fn part_of_a_long_value() {
    with_other(|asker, other, id| {
        let value = vec![b'x'; LONG * 2];
        let whole = request(&[b"SET", b"client_sizes:long", &value]);
        other.send(&whole[..whole.len() - LONG]);
        let line = wait_for(asker, id, |line| size(line, "qbuf") >= LONG);
        assert!(size(&line, "tot-mem") > LONG, "{line}");
        other.send(&whole[whole.len() - LONG..]);
        other.expect_reply(OK);
        wait_for(asker, id, |line| size(line, "qbuf") == 0);
    });
}

#[test]
fn requests_behind_one_that_waits() {
    with_other(|asker, other, id| {
        let key = b"client_sizes:list";
        let rest = request(&[b"SET", b"client_sizes:after", b"value"]);
        let waiting = request(&[b"BLPOP", key, b"0"]);
        let (first, last) = rest.split_at(rest.len() - 4);
        other.send(&[&*waiting, first].concat());
        let line = wait_for(asker, id, |line| field(line, "flags") == "b");
        assert!(size(&line, "qbuf") > 0, "{line}");
        assert_eq!(size(&line, "argv-mem"), key.len() + 6, "{line}");
        run(asker, "RPUSH client_sizes:list x", b":1\r\n");
        other.send(last);
        other.expect_reply(&[&*array(&["client_sizes:list", "x"]), OK].concat());
        wait_for(asker, id, |line| size(line, "qbuf") == 0);
    });
}

#[test]
fn words_of_a_transaction() {
    with_other(|asker, other, id| {
        let value = vec![b'x'; LONG];
        for (end, reply) in [("EXEC", b"*1\r\n+OK\r\n".as_slice()), ("DISCARD", OK)] {
            run(other, "MULTI", OK);
            other.send(&request(&[b"SET", b"client_sizes:queued", &value]));
            other.expect_reply(QUEUED);
            let line = wait_for(asker, id, |line| size(line, "multi-mem") > LONG);
            assert!(memory(&line) > LONG, "{line}");
            run(other, end, reply);
            wait_for(asker, id, |line| size(line, "multi-mem") == 0);
        }
    });
}

#[test]
fn watched_keys() {
    on_connection(|connection| {
        let before = own_memory(connection);
        connection.send(&request(&[b"WATCH", &[b'x'; LONG]]));
        connection.expect_reply(OK);
        let watching = own_memory(connection);
        assert!(watching >= before + LONG, "{before} {watching}");
        run(connection, "UNWATCH", OK);
        let after = own_memory(connection);
        assert!(watching >= after + LONG, "{watching} {after}");
    });
}

#[test]
fn channels() {
    with_other(|asker, other, id| {
        let name = vec![b'x'; LONG];
        for start in ["", "p", "s"] {
            let [kind, last] = ["subscribe", "unsubscribe"].map(|end| format!("{start}{end}"));
            let before = memory(&wait_for(asker, id, |_| true));
            for (command, count) in [(kind, 1), (last, 0)] {
                other.send(&request(&[command.as_bytes(), &name]));
                let (command, name) = (bulk(command.as_bytes()), bulk(&name));
                let count = format!(":{count}\r\n").into_bytes();
                other.expect_reply(&[b"*3\r\n", &*command, &name, &count].concat());
                let is_joined = count == b":1\r\n";
                wait_for(asker, id, |line| {
                    (memory(line) >= before + LONG) == is_joined
                });
            }
        }
    });
}

#[test]
fn replies_that_are_not_read() {
    with_other(|asker, other, id| {
        let (value, count) = (vec![b'x'; LONG], 400);
        set(asker, b"client_sizes:unread", &value);
        let one = request(&[b"GET", b"client_sizes:unread"]);
        other.send(&one.repeat(count));
        let line = wait_for(asker, id, |line| {
            unsent(line) > 0 && field(line, "events") == "rw"
        });
        assert!(size(&line, "tot-mem") > unsent(&line), "{line}");
        for _ in 0..count {
            other.expect_reply(&bulk(&value));
        }
        wait_for(asker, id, |line| {
            unsent(line) == 0 && field(line, "events") == "r"
        });
    });
}

#[test]
fn bytes_and_commands_so_far() {
    with_other(|asker, other, id| {
        let names = ["tot-net-in", "tot-net-out", "tot-cmds"];
        let numbers = |line: &str| names.map(|name| size(line, name));
        let asked = request(&[b"CLIENT", b"INFO"]).len();
        let line = read_text(other, "CLIENT INFO");
        let mut expected = numbers(&line);
        expected[1] += bulk(line.as_bytes()).len();
        expected[2] += 1;
        assert!(expected[0] >= asked * 2, "{line}");
        let steps: [(&[&str], &[u8], usize); 6] = [
            (&["SET", "client_sizes:count", "1"], OK, 1),
            (&["GET", "client_sizes:count"], b"$1\r\n1\r\n", 1),
            (&["MULTI"], OK, 1),
            (&["PING"], QUEUED, 0),
            (&["EXEC"], b"*1\r\n+PONG\r\n", 2),
            (
                &["EVAL", "return server.call('ping')", "0"],
                b"+PONG\r\n",
                2,
            ),
        ];
        for (words, reply, calls) in steps {
            let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
            let sent = request(&words);
            other.send(&sent);
            other.expect_reply(reply);
            expected[0] += sent.len();
            expected[1] += reply.len();
            expected[2] += calls;
            wait_for(asker, id, |line| numbers(line) == expected);
        }
    });
}
