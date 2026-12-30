use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{
    Connection, OK, OwnServer, bulk, exchange, free_port, get, on_connections, request, run,
    start_server, start_server_with,
};

const BUSY: &[u8] =
    b"-BUSY Valkey is busy running a script. You can only call SCRIPT KILL or SHUTDOWN NOSAVE.\r\n";
const NOT_SERVED: &str = "-CLUSTERDOWN Hash slot not served";
const NOT_LOCAL: &str = "-ERR Attempted to access a non local key in a cluster node";
const OTHER_SLOT: &str = "-ERR Script attempted to access keys that do not hash to the same slot";
const CROSS_SLOT: &str = "-CROSSSLOT Keys in request don't hash to the same slot";
const FLAGGED: &str = "#!lua\n";
const CROSSING: &str = "#!lua flags=allow-cross-slot-keys\n";
const LONGEST_WAIT: Duration = Duration::from_secs(20);

fn eval(script: &str, keys: &[&str], values: &[&str]) -> Vec<u8> {
    let count = keys.len().to_string();
    let words = [&["EVAL", script, &count], keys, values].concat();
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    request(&words)
}

fn busy_for(seconds: f64, then: &str) -> Vec<u8> {
    let script = format!(
        "local start = os.clock() while os.clock() - start < {seconds} do end return {then}"
    );
    eval(&script, &[], &[])
}

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap()
}

fn expect_start(connection: &mut Connection, start: &str) {
    let line = receive_line(connection);
    assert!(
        line.starts_with(start),
        "expected {start:?}, received {line:?}"
    );
}

fn receive_number(connection: &mut Connection) -> i64 {
    let line = receive_line(connection);
    let number = line
        .strip_prefix(':')
        .and_then(|rest| rest.trim().parse().ok());
    number.unwrap_or_else(|| panic!("expected a number, received {line:?}"))
}

fn wait_until(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while !done() {
        assert!(Instant::now() < deadline, "waited too long");
        sleep(Duration::from_millis(10));
    }
}

fn expect_late_reply(connection: &mut Connection, expected: &[u8]) {
    let mut reply = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    while reply.len() < expected.len() && Instant::now() < deadline {
        reply.extend(connection.receive_for(Duration::from_millis(20)).0);
    }
    assert_eq!(
        reply.escape_ascii().to_string(),
        expected.escape_ascii().to_string()
    );
}

fn wait_until_busy(connection: &mut Connection) {
    wait_until(|| {
        run_line(connection, "PING");
        receive_line(connection).as_bytes() == BUSY
    });
}

fn run_line(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn start_with_threshold(milliseconds: u32) -> OwnServer {
    let server = start_server();
    let line = format!("CONFIG SET busy-reply-threshold {milliseconds}");
    run(&mut server.connect("setup: "), &line, OK);
    server
}

fn start_half_a_cluster() -> OwnServer {
    let bus_port = free_port().unwrap().to_string();
    let mut arguments = vec!["--cluster-enabled", "yes", "--cluster-port", &bus_port];
    arguments.extend(["--cluster-config-file", "nodes.conf"]);
    arguments.extend(["--cluster-require-full-coverage", "no"]);
    arguments.extend(["--cluster-node-timeout", "1000"]);
    let server = start_server_with(&arguments, &[]);
    let mut connection = server.connect("setup: ");
    run(&mut connection, "CLUSTER ADDSLOTSRANGE 0 8191", OK);
    wait_until(|| {
        run_line(&mut connection, "SET b first");
        receive_line(&mut connection).as_bytes() == OK
    });
    server
}

fn check_in_cluster(cases: &[(&str, &str, &[&str], &str)]) {
    let server = start_half_a_cluster();
    let mut connection = server.connect("");
    for (flags, script, keys, start) in cases {
        println!("{flags}{script} {keys:?}");
        connection.send(&eval(&format!("{flags}{script}"), keys, &[]));
        expect_start(&mut connection, start);
    }
    connection.expect_nothing_more();
}

#[test]
fn scripts_and_commands_add_up() {
    let add = "local old = tonumber(redis.call('GET', KEYS[1]) or 0) \
        redis.call('SET', KEYS[1], old + ARGV[1]) return 1";
    let count = "redis.call('HINCRBY', KEYS[1], ARGV[1], 1) \
        redis.call('HINCRBY', KEYS[1], 'all', 1) return 1";
    on_connections(8, |connections| {
        scope(|scope| {
            for (number, connection) in connections.iter_mut().enumerate() {
                scope.spawn(move || {
                    let step = [
                        eval(add, &["sum:n"], &["3"]),
                        request(&[b"INCR", b"sum:n"]),
                        eval(count, &["sum:h"], &[&number.to_string()]),
                        request(&[b"HINCRBY", b"sum:h", b"all", b"5"]),
                    ];
                    for _ in 0..10 {
                        connection.send(&step.concat().repeat(20));
                        for _ in 0..20 {
                            connection.expect_reply(b":1\r\n");
                            receive_number(connection);
                            connection.expect_reply(b":1\r\n");
                            receive_number(connection);
                        }
                    }
                });
            }
        });
        get(&mut connections[0], b"sum:n", &bulk(b"6400"));
        run(&mut connections[0], "HGET sum:h all", &bulk(b"9600"));
        for number in 0..8 {
            let line = format!("HGET sum:h {number}");
            run(&mut connections[0], &line, &bulk(b"200"));
        }
    });
}

#[test]
fn moves_never_change_the_sum() {
    let move_some = "local have = tonumber(redis.call('GET', KEYS[1])) \
        local some = math.min(have, tonumber(ARGV[1])) \
        redis.call('DECRBY', KEYS[1], some) redis.call('INCRBY', KEYS[2], some) return 1";
    let add_up = "local sum = 0 \
        for _, value in ipairs(redis.call('MGET', unpack(KEYS))) do sum = sum + value end \
        return sum";
    let accounts = ["move:0", "move:1", "move:2", "move:3"];
    on_connections(6, |connections| {
        let line = "MSET move:0 250 move:1 250 move:2 250 move:3 250";
        run(&mut connections[0], line, OK);
        scope(|scope| {
            for (number, connection) in connections.iter_mut().enumerate() {
                scope.spawn(move || {
                    for step in 0..200 {
                        let from = accounts[(number + step) % 4];
                        let to = accounts[(number + step * 3 + 1) % 4];
                        let amount = (step * 7 % 90).to_string();
                        exchange(
                            connection,
                            &eval(move_some, &[from, to], &[&amount]),
                            b":1\r\n",
                        );
                        exchange(connection, &eval(add_up, &accounts, &[]), b":1000\r\n");
                    }
                });
            }
        });
    });
}

#[test]
fn keys_not_declared() {
    let script = "for number = 0, 9 do redis.call('INCR', 'hidden:' .. number) end \
        redis.call('RPUSH', 'hidden:list', ARGV[1]) return redis.call('LLEN', 'hidden:list') > 0";
    on_connections(6, |connections| {
        scope(|scope| {
            for (number, connection) in connections.iter_mut().enumerate() {
                scope.spawn(move || {
                    for step in 0..200 {
                        if number % 2 == 0 {
                            exchange(connection, &eval(script, &[], &["v"]), b":1\r\n");
                        } else {
                            let key = format!("hidden:{}", step % 10);
                            connection.send(&request(&[b"INCR", key.as_bytes()]));
                            receive_number(connection);
                        }
                    }
                });
            }
        });
        for number in 0..10 {
            get(
                &mut connections[0],
                format!("hidden:{number}").as_bytes(),
                &bulk(b"660"),
            );
        }
        run(&mut connections[0], "LLEN hidden:list", b":600\r\n");
    });
}

#[test]
fn no_client_sees_half_a_script() {
    let write = "for number = 1, 20 do redis.call('SET', 'whole:' .. number, ARGV[1]) end return 1";
    let same = "for number = 2, 20 do \
        if redis.call('GET', 'whole:' .. number) ~= redis.call('GET', 'whole:1') then return 0 end \
        end return 1";
    on_connections(5, |connections| {
        exchange(
            &mut connections[0],
            &eval(write, &[], &["10000"]),
            b":1\r\n",
        );
        scope(|scope| {
            for (number, connection) in connections.iter_mut().enumerate() {
                scope.spawn(move || {
                    for step in 0..200 {
                        if number < 2 {
                            let value = (10_000 + number * 1000 + step).to_string();
                            exchange(connection, &eval(write, &[], &[&value]), b":1\r\n");
                        } else if number == 2 {
                            exchange(connection, &eval(same, &[], &[]), b":1\r\n");
                        } else {
                            run_line(connection, "MGET whole:1 whole:20 whole:7");
                            connection.expect_reply(b"*3\r\n");
                            let values = connection.receive_exactly(33);
                            assert_eq!(values, values[..11].repeat(3));
                        }
                    }
                });
            }
        });
    });
}

#[test]
fn hidden_keys_end_a_watch() {
    on_connections(2, |connections| {
        let [watching, other] = connections else {
            unreachable!()
        };
        for (script, reply) in [
            (
                "return redis.call('INCR', 'watch:' .. 'n')",
                b"*-1\r\n".as_slice(),
            ),
            (
                "return redis.call('EXISTS', 'watch:' .. 'n')",
                b"*1\r\n+PONG\r\n",
            ),
        ] {
            run(watching, "WATCH watch:n", OK);
            exchange(other, &eval(script, &[], &[]), b":1\r\n");
            run(watching, "MULTI", OK);
            run(watching, "PING", b"+QUEUED\r\n");
            run(watching, "EXEC", reply);
        }
    });
}

#[test]
fn a_waiting_client_sees_the_end_of_a_script() {
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        run_line(waiting, "BLPOP wake:list 0");
        let gone = "redis.call('RPUSH', 'wake:list', 'a') return redis.call('DEL', 'wake:list')";
        exchange(other, &eval(gone, &[], &[]), b":1\r\n");
        waiting.expect_nothing_more();
        let changed = "redis.call('RPUSH', 'wake:list', 'a', 'b', 'c') \
            redis.call('LPOP', 'wake:list') return redis.call('LLEN', 'wake:list')";
        exchange(other, &eval(changed, &[], &[]), b":2\r\n");
        waiting.expect_reply(b"*2\r\n$9\r\nwake:list\r\n$1\r\nb\r\n");
        run(other, "LLEN wake:list", b":1\r\n");
    });
}

#[test]
fn clients_wait_below_the_threshold() {
    for threshold in [60_000, 0] {
        let server = start_with_threshold(threshold);
        let mut runner = server.connect("runner: ");
        let mut other = server.connect("other: ");
        runner.send(&busy_for(0.4, "redis.call('INCR', 'n')"));
        sleep(Duration::from_millis(150));
        run_line(&mut other, "INCR n");
        run_line(&mut other, "SCRIPT KILL");
        other.expect_nothing_more();
        expect_late_reply(
            &mut other,
            b":2\r\n-NOTBUSY No scripts in execution right now.\r\n",
        );
        expect_late_reply(&mut runner, b":1\r\n");
    }
}

#[test]
fn clients_are_refused_above_the_threshold() {
    let server = start_with_threshold(200);
    let mut runner = server.connect("runner: ");
    let mut early = server.connect("early: ");
    let mut late = server.connect("late: ");
    runner.send(&busy_for(0.8, "redis.call('INCR', 'n')"));
    sleep(Duration::from_millis(150));
    run_line(&mut early, "INCR n");
    early.expect_reply(BUSY);
    wait_until_busy(&mut late);
    for line in [
        "INCR n",
        "EVAL return 0",
        "EVALSHA x 0",
        "SCRIPT FLUSH",
        "CONFIG GET x",
        "DBSIZE",
        "ECHO a",
        "PUBLISH a b",
        "CLIENT LIST",
        "TIME",
    ] {
        run(&mut late, line, BUSY);
    }
    for line in ["WATCH n", "UNWATCH", "SELECT 1", "SELECT 0", "MULTI"] {
        run(&mut late, line, OK);
    }
    run(&mut late, "GET n", BUSY);
    let refused = String::from_utf8_lossy(&BUSY[1..]);
    let aborted = format!("-EXECABORT Transaction discarded because of: {refused}");
    run(&mut late, "EXEC", aborted.as_bytes());
    run(
        &mut late,
        "NOTHING",
        b"-ERR unknown command 'NOTHING', with args beginning with: \r\n",
    );
    run(
        &mut late,
        "GET",
        b"-ERR wrong number of arguments for 'get' command\r\n",
    );
    let is_over = (0..2000).any(|_| {
        sleep(Duration::from_millis(10));
        run_line(&mut late, "PING");
        receive_line(&mut late) == "+PONG\r\n"
    });
    assert!(is_over, "the script did not end");
    runner.expect_reply(b":1\r\n");
    run(&mut early, "INCR n", b":2\r\n");
    run(&mut late, "INCR n", b":3\r\n");
}

#[test]
fn values_of_the_threshold() {
    let server = start_server();
    let mut connection = server.connect("");
    let expect_value = |connection: &mut Connection, value: &str| {
        for name in ["busy-reply-threshold", "lua-time-limit"] {
            run_line(connection, &format!("CONFIG GET {name}"));
            let pair = [bulk(name.as_bytes()), bulk(value.as_bytes())].concat();
            connection.expect_reply(&[b"*2\r\n", pair.as_slice()].concat());
        }
    };
    expect_value(&mut connection, "5000");
    let failed = "-ERR CONFIG SET failed (possibly related to argument 'busy-reply-threshold') - ";
    let not_a_number = "argument couldn't be parsed into an integer";
    let outside = "argument must be between 0 and 9223372036854775807 inclusive";
    for (value, reason) in [
        ("abc", not_a_number),
        ("", not_a_number),
        ("1.5", not_a_number),
        ("10ms", not_a_number),
        ("9223372036854775808", not_a_number),
        ("-1", outside),
        ("5 busy-reply-threshold 6", "duplicate parameter"),
    ] {
        let line = format!("CONFIG SET busy-reply-threshold {value}");
        run(
            &mut connection,
            &line,
            format!("{failed}{reason}\r\n").as_bytes(),
        );
    }
    expect_value(&mut connection, "5000");
    for (name, value) in [
        ("busy-reply-threshold", "0"),
        ("lua-time-limit", "77"),
        ("BUSY-reply-threshold", "9223372036854775807"),
    ] {
        run(&mut connection, &format!("CONFIG SET {name} {value}"), OK);
        expect_value(&mut connection, value);
    }
}

#[test]
fn keys_of_another_slot() {
    let two = "redis.call('SET', 'b', 'v') return redis.call('SET', 'bar', 'v')";
    let bar = "return redis.call('SET', 'bar', 'v')";
    check_in_cluster(&[
        ("", "return #KEYS", &["b", "{b}1"], ":2"),
        ("", "return #KEYS", &["b", "bar"], CROSS_SLOT),
        (CROSSING, "return #KEYS", &["b", "bar"], CROSS_SLOT),
        ("", two, &[], "+OK"),
        ("", bar, &["b"], "+OK"),
        ("", "return redis.call('EXISTS', 'bar')", &["b"], ":1"),
        (FLAGGED, two, &[], OTHER_SLOT),
        (FLAGGED, bar, &["b"], OTHER_SLOT),
        (FLAGGED, bar, &[], "+OK"),
        (CROSSING, two, &[], "+OK"),
        (CROSSING, bar, &["b"], "+OK"),
        (
            CROSSING,
            "return redis.call('MGET', 'b', 'bar')",
            &[],
            NOT_LOCAL,
        ),
        ("", "return redis.call('MGET', 'b', 'bar')", &[], NOT_LOCAL),
        ("", "return #redis.call('MGET', 'b', '{b}1')", &[], ":2"),
        (
            "#!lua flags=no-cluster\n",
            "return 1",
            &[],
            "-ERR Can not run script on cluster",
        ),
    ]);
}

#[test]
fn keys_of_another_server() {
    let set = "return redis.call('SET', KEYS[1], 'v')";
    let hidden = "return redis.call('SET', 'a', 'v')";
    let half = "redis.call('SET', 'half', 'v') return redis.call('SET', 'a', 'v')";
    let caught = "return {err = redis.pcall('GET', 'a').err}";
    check_in_cluster(&[
        ("", set, &["b"], "+OK"),
        ("", set, &["a"], NOT_SERVED),
        ("", "return 1", &["a"], NOT_SERVED),
        ("", "return 1", &["a", "b"], CROSS_SLOT),
        ("", hidden, &[], NOT_LOCAL),
        ("", hidden, &["b"], NOT_LOCAL),
        (FLAGGED, hidden, &[], NOT_LOCAL),
        (CROSSING, hidden, &[], NOT_LOCAL),
        ("", caught, &[], NOT_LOCAL),
        ("", half, &[], NOT_LOCAL),
        ("", "return redis.call('DBSIZE')", &[], ":"),
        (
            "",
            "return redis.call('SELECT', 1)",
            &[],
            "-ERR DB index is out of range",
        ),
        ("", "return redis.call('PING')", &["b"], "+PONG"),
    ]);
}

#[test]
fn a_replica_gets_whole_scripts() {
    let primary = start_server();
    let port = primary.port().to_string();
    let replica = start_server_with(&["--replicaof", "127.0.0.1", &port], &[]);
    let mut writer = primary.connect("primary: ");
    let mut reader = replica.connect("replica: ");
    run(&mut writer, "MSET all:1 1000 all:2 1000 all:50 1000", OK);
    wait_until(|| {
        run_line(&mut reader, "EXISTS all:1 all:2 all:50");
        receive_line(&mut reader) == ":3\r\n"
    });
    let write = "for number = 1, 50 do redis.call('SET', 'all:' .. number, ARGV[1]) end return 1";
    let requests: Vec<_> = (1000..1300)
        .map(|value| eval(write, &[], &[&value.to_string()]))
        .collect();
    writer.send(&requests.concat());
    wait_until(|| {
        run_line(&mut reader, "MGET all:1 all:2 all:50");
        reader.expect_reply(b"*3\r\n");
        let values = reader.receive_exactly(30);
        assert_eq!(values, values[..10].repeat(3));
        values.starts_with(b"$4\r\n1299")
    });
    writer.expect_reply(&b":1\r\n".repeat(300));
    let fails = "redis.call('SET', 'all:1', 'x') redis.call('LPUSH', 'all:2', 'x')";
    writer.send(&eval(fails, &[], &[]));
    expect_start(&mut writer, "-WRONGTYPE");
    run(&mut writer, "WAIT 1 4000", b":1\r\n");
    get(&mut reader, b"all:1", &bulk(b"x"));
    get(&mut reader, b"all:2", &bulk(b"1299"));
    reader.send(&eval(fails, &[], &[]));
    expect_start(&mut reader, "-READONLY");
    exchange(
        &mut reader,
        &eval("return redis.call('GET', KEYS[1])", &["all:1"], &[]),
        &bulk(b"x"),
    );
}
