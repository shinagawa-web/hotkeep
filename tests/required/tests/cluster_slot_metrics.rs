use std::thread::sleep;
use std::time::{Duration, Instant};

use support::{Connection, OK, OwnServer, exchange, request, run, start_cluster_with_replicas};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const SETTING: &str = "cluster-slot-stats-enabled";
const METRICS: [&str; 4] = [
    "key-count",
    "cpu-usec",
    "network-bytes-in",
    "network-bytes-out",
];

type Counts = (u64, usize, usize);

fn start_with(followed: &[usize]) -> (Vec<OwnServer>, [Connection; 2]) {
    let servers = start_cluster_with_replicas(1, followed);
    let mut connections = ["first: ", "second: "].map(|name| servers[0].connect(name));
    let line = format!("CONFIG SET {SETTING} yes");
    run(&mut connections[0], &line, OK);
    (servers, connections)
}

fn start() -> (Vec<OwnServer>, [Connection; 2]) {
    start_with(&[])
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn read_number(connection: &mut Connection) -> u64 {
    read_line(connection)[1..].parse().unwrap()
}

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn read_rows(connection: &mut Connection, words: &str) -> Vec<(u64, Counts)> {
    send(connection, &format!("CLUSTER SLOT-STATS {words}"));
    let count = read_number(connection);
    let rows = (0..count).map(|_| {
        assert_eq!(read_line(connection), "*2");
        let slot = read_number(connection);
        assert_eq!(read_line(connection), "*8");
        let counts = METRICS.map(|name| {
            assert_eq!(read_line(connection), format!("${}", name.len()));
            assert_eq!(read_line(connection), name);
            read_number(connection)
        });
        let [_, spent, received, sent] = counts;
        (slot, (spent, received as usize, sent as usize))
    });
    rows.collect()
}

fn read(connection: &mut Connection, slot: usize) -> Counts {
    read_rows(connection, &format!("SLOTSRANGE {slot} {slot}"))[0].1
}

fn length(line: &str) -> usize {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    request(&words).len()
}

/// The bytes of slot 5061 after the lines, and whether time was counted.
fn expect(connections: &mut [Connection; 2], lines: &[(&str, &[u8])], bytes: (usize, usize)) {
    let [watcher, connection] = connections;
    run(watcher, "CONFIG RESETSTAT", OK);
    for (line, reply) in lines {
        run(connection, line, reply);
    }
    let (_, received, sent) = read(watcher, 5061);
    assert_eq!((received, sent), bytes, "after {lines:?}");
}

fn expect_script(connections: &mut [Connection; 2], text: &str, reply: &[u8], sent: usize) {
    let [watcher, connection] = connections;
    let script = request(&[b"EVAL", text.as_bytes(), b"1", b"bar"]);
    run(watcher, "CONFIG RESETSTAT", OK);
    exchange(connection, &script, reply);
    let received = script.len() * usize::from(sent > 7);
    let (spent, in_bytes, out_bytes) = read(watcher, 5061);
    assert_eq!((in_bytes, out_bytes), (received, sent), "after {text:?}");
    assert!(received > 0 || spent == 0, "after {text:?}");
}

#[test]
fn the_setting() {
    let (_servers, [mut connection, _]) = start();
    let show = |value: &str| {
        let size = value.len();
        format!("*2\r\n$26\r\n{SETTING}\r\n${size}\r\n{value}\r\n").into_bytes()
    };
    let (get, set) = (
        format!("CONFIG GET {SETTING}"),
        format!("CONFIG SET {SETTING}"),
    );
    run(&mut connection, &get, &show("yes"));
    run(&mut connection, "SET bar v", OK);
    let bytes = (length("SET bar v"), OK.len());
    let (_, received, sent) = read(&mut connection, 5061);
    assert_eq!((received, sent), bytes);
    let error = format!(
        "-ERR CONFIG SET failed (possibly related to argument '{SETTING}') - \
        argument must be 'yes' or 'no'\r\n"
    );
    run(&mut connection, &format!("{set} x"), error.as_bytes());
    run(&mut connection, &format!("{set} NO"), OK);
    run(&mut connection, &get, &show("no"));
    run(&mut connection, "GET bar", b"$1\r\nv\r\n");
    let only_keys = b"*1\r\n*2\r\n:5061\r\n*2\r\n$9\r\nkey-count\r\n:1\r\n";
    let line = "CLUSTER SLOT-STATS SLOTSRANGE 5061 5061";
    run(&mut connection, line, only_keys);
    for metric in &METRICS[1..] {
        let error = b"-ERR Unrecognized sort metric for ORDERBY.\r\n";
        let line = format!("CLUSTER SLOT-STATS ORDERBY {metric}");
        run(&mut connection, &line, error);
    }
    run(&mut connection, &format!("{set} yes"), OK);
    let (_, received, sent) = read(&mut connection, 5061);
    assert_eq!((received, sent), bytes);
}

#[test]
fn the_start_argument() {
    let bus_port = support::free_port().unwrap().to_string();
    let setting = format!("--{SETTING}");
    let arguments = ["--cluster-enabled", "yes", "--cluster-port", &bus_port];
    let arguments = [&arguments[..], &[&setting, "yes"]].concat();
    let server = support::start_server_with(&arguments, &[]);
    let mut connection = server.connect("first: ");
    run(&mut connection, "CLUSTER ADDSLOTSRANGE 0 16383", OK);
    assert_eq!(read(&mut connection, 1), (0, 0, 0));
    let line = format!("CONFIG GET {SETTING}");
    let reply = format!("*2\r\n$26\r\n{SETTING}\r\n$3\r\nyes\r\n");
    run(&mut connection, &line, reply.as_bytes());
}

#[test]
fn bytes_of_commands() {
    let (_servers, mut both) = start();
    let set = length("SET bar v");
    expect(&mut both, &[("SET bar v", OK)], (set, 5));
    let steps: [(&str, &[u8]); 2] = [("SET bar v", OK), ("GET bar", b"$1\r\nv\r\n")];
    expect(&mut both, &steps, (set + length("GET bar"), 12));
    let error = b"-ERR syntax error\r\n";
    let line = "SET bar v nope";
    expect(&mut both, &[(line, error)], (length(line), error.len()));
    let error = b"-ERR wrong number of arguments for 'get' command\r\n";
    expect(&mut both, &[("GET", error)], (0, 0));
    expect(&mut both, &[("GET bar x", error)], (0, 0));
    let error = b"-CROSSSLOT Keys in request don't hash to the same slot\r\n";
    expect(&mut both, &[("MGET bar foo", error)], (0, 0));
    expect(&mut both, &[("PING", b"+PONG\r\n")], (0, 0));
    run(&mut both[0], "CONFIG RESETSTAT", OK);
    exchange(&mut both[1], b"GET bar\r\n", b"$1\r\nv\r\n");
    let (_, received, sent) = read(&mut both[0], 5061);
    assert_eq!((received, sent), (9, 7));
    run(&mut both[0], "CONFIG RESETSTAT", OK);
    let skip = request(&[b"CLIENT", b"REPLY", b"SKIP"]);
    both[1].send(&[skip, request(&[b"GET", b"bar"])].concat());
    run(&mut both[1], "PING", b"+PONG\r\n");
    let (_, received, sent) = read(&mut both[0], 5061);
    assert_eq!((received, sent), (length("GET bar"), 0));
}

#[test]
fn bytes_of_transactions() {
    let (_servers, mut both) = start();
    let (set, get, ping) = ("SET bar v", "GET bar", "PING");
    let ends = length("MULTI") + length("EXEC");
    let begin = [("MULTI", OK), (set, QUEUED)];
    let after = |rest: &[(&'static str, &'static [u8])]| [&begin[..], rest].concat();
    expect(&mut both, &begin, (length(set), 0));
    expect(&mut both, &[("DISCARD", OK)], (0, 0));
    let steps = after(&[("EXEC", b"*1\r\n+OK\r\n")]);
    expect(&mut both, &steps, (length(set) + ends, 18));
    let reply = b"*2\r\n+OK\r\n$1\r\nv\r\n";
    let steps = after(&[(get, QUEUED), ("EXEC", reply)]);
    let received = length(set) + length(get) + ends;
    expect(&mut both, &steps, (received, 9 + 16 + 16));
    let steps = after(&[(ping, QUEUED), ("EXEC", b"*2\r\n+OK\r\n+PONG\r\n")]);
    expect(&mut both, &steps, (length(set) + ends, 41));
    let error = b"-CROSSSLOT Keys in request don't hash to the same slot\r\n";
    let steps = after(&[("SET foo v", QUEUED), ("EXEC", error)]);
    expect(&mut both, &steps, (length(set), 0));
    let steps = [("MULTI", OK), (ping, QUEUED), ("EXEC", b"*1\r\n+PONG\r\n")];
    expect(&mut both, &steps, (0, 0));
    assert!(read(&mut both[0], 5061).0 == 0);
}

#[test]
fn scripts() {
    let (_servers, mut both) = start();
    run(&mut both[0], "SET bar v", OK);
    let value = b"$1\r\nv\r\n";
    let call = "return redis.call('GET',KEYS[1])";
    expect_script(&mut both, call, value, 7);
    expect_script(&mut both, &format!("#!lua\n{call}"), value, 14);
    let text = "#!lua\nredis.call('GET','bar') redis.call('GET','bar') return 'v'";
    expect_script(&mut both, text, value, 21);
    run(&mut both[0], "CONFIG RESETSTAT", OK);
    run(&mut both[1], "EVAL return{1} 1 bar", b"*1\r\n:1\r\n");
    let (_, received, sent) = read(&mut both[0], 5061);
    assert_eq!((received, sent), (length("EVAL return{1} 1 bar"), 8));
    let text = b"return redis.call('GET',KEYS[1])";
    let script = request(&[b"EVAL", text, b"1", b"bar"]);
    run(&mut both[0], "CONFIG RESETSTAT", OK);
    run(&mut both[1], "MULTI", OK);
    exchange(&mut both[1], &script, QUEUED);
    run(&mut both[1], "EXEC", b"*1\r\n$1\r\nv\r\n");
    assert_eq!(read(&mut both[0], 5061), (0, script.len(), 7));
}

#[test]
fn time_of_slow_commands() {
    let (_servers, [mut watcher, mut connection]) = start();
    let loops = b"for i=1,20000000 do end return 1";
    let started = Instant::now();
    exchange(
        &mut connection,
        &request(&[b"EVAL", loops, b"1", b"bar"]),
        b":1\r\n",
    );
    let most = started.elapsed().as_micros() as u64;
    let (spent, ..) = read(&mut watcher, 5061);
    assert!((most / 3..=most).contains(&spent), "{spent} of {most}");
    run(&mut watcher, "SET foo v", OK);
    for (words, first) in [
        ("cpu-usec LIMIT 1", 5061),
        ("network-bytes-in LIMIT 1 DESC", 5061),
        ("network-bytes-out LIMIT 1", 12182),
        ("cpu-usec ASC LIMIT 1", 0),
    ] {
        let rows = read_rows(&mut watcher, &format!("ORDERBY {words}"));
        assert_eq!(rows.iter().map(|row| row.0).collect::<Vec<_>>(), [first]);
    }
    run(&mut watcher, "CLUSTER DELSLOTS 5061", OK);
    run(&mut watcher, "CLUSTER ADDSLOTS 5061", OK);
    assert_eq!(read(&mut watcher, 5061), (0, 0, 0));
}

#[test]
fn commands_that_wait() {
    let (_servers, [mut watcher, mut connection]) = start();
    send(&mut connection, "BLPOP bar 0");
    sleep(Duration::from_millis(100));
    assert_eq!(read(&mut watcher, 5061), (0, 0, 0));
    run(&mut watcher, "RPUSH bar v", b":1\r\n");
    let reply = b"*2\r\n$3\r\nbar\r\n$1\r\nv\r\n";
    connection.expect_reply(reply);
    run(&mut connection, "PING", b"+PONG\r\n");
    let (_, received, sent) = read(&mut watcher, 5061);
    let asked = length("BLPOP bar 0") + length("RPUSH bar v");
    assert_eq!((received, sent), (asked, reply.len() + 4));
    run(&mut watcher, "CONFIG RESETSTAT", OK);
    run(&mut connection, "BLPOP bar 0.01", b"*-1\r\n");
    let (_, received, sent) = read(&mut watcher, 5061);
    assert_eq!((received, sent), (0, 0));
}

#[test]
fn messages_of_sharded_channels() {
    let (_servers, [mut watcher, mut connection]) = start();
    let confirmed = b"*3\r\n$10\r\nssubscribe\r\n$3\r\nbar\r\n:1\r\n";
    run(&mut connection, "SSUBSCRIBE bar", confirmed);
    let message = b"*3\r\n$8\r\nsmessage\r\n$3\r\nbar\r\n$5\r\nhello\r\n";
    run(&mut watcher, "SPUBLISH bar hello", b":1\r\n");
    connection.expect_reply(message);
    let (_, received, sent) = read(&mut watcher, 5061);
    let asked = length("SSUBSCRIBE bar") + length("SPUBLISH bar hello");
    assert_eq!(
        (received, sent),
        (asked, confirmed.len() + message.len() + 4)
    );
}

#[test]
fn bytes_for_replicas() {
    let (_servers, [mut watcher, _]) = start_with(&[0]);
    run(&mut watcher, "SET bar v", OK);
    run(&mut watcher, "CONFIG RESETSTAT", OK);
    run(&mut watcher, "SET bar v", OK);
    run(&mut watcher, "WAIT 1 10000", b":1\r\n");
    let (_, received, sent) = read(&mut watcher, 5061);
    assert_eq!(received, length("SET bar v"));
    assert!((OK.len() + 20..100).contains(&sent), "{sent}");
}
