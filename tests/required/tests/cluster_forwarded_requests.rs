use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, bulk, free_port, request, run};
use support::{start_cluster, start_server_with};

// With two servers, the first has the slots of {bar} and {hello}, the second has that of {foo}.
const FOO: usize = 12182;
const SETTING: &str = "cluster-forward-requests";
const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const PONG: &[u8] = b"+PONG\r\n";

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let end = b"the end of the reply";
    let echo = bulk(end);
    connection.send(&[request(&words), request(&[b"ECHO", end])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(&echo) {
        reply.extend(connection.receive_exactly(1));
    }
    reply.truncate(reply.len() - echo.len());
    String::from_utf8(reply).unwrap()
}

fn is_valkey(connection: &mut Connection) -> bool {
    ask(connection, "INFO server").contains("server_name:valkey")
}

fn moved(slot: usize, server: &OwnServer) -> Vec<u8> {
    format!("-MOVED {slot} 127.0.0.1:{}\r\n", server.port()).into_bytes()
}

/// Two servers that pass requests on. There are none when Valkey runs, which cannot do this.
fn start() -> Option<(Vec<OwnServer>, Vec<Connection>)> {
    let servers = start_cluster(2);
    let connections = servers.iter().map(|server| server.connect("server: "));
    let mut connections: Vec<_> = connections.collect();
    if is_valkey(&mut connections[0]) {
        return None;
    }
    for connection in &mut connections {
        run(connection, &format!("CONFIG SET {SETTING} yes"), OK);
    }
    Some((servers, connections))
}

#[test]
fn requests_are_not_passed_on_unless_it_is_turned_on() {
    let servers = start_cluster(2);
    let mut connection = servers[0].connect("first: ");
    run(&mut connection, "SET {foo} 1", &moved(FOO, &servers[1]));
    if is_valkey(&mut connection) {
        return;
    }
    let shown = |value: &str| {
        [
            b"*2\r\n".to_vec(),
            bulk(SETTING.as_bytes()),
            bulk(value.as_bytes()),
        ]
    };
    let question = format!("CONFIG GET {SETTING}");
    run(&mut connection, &question, &shown("no").concat());
    run(&mut connection, &format!("CONFIG SET {SETTING} yes"), OK);
    run(&mut connection, "SET {foo} 1", OK);
    run(&mut connection, &format!("CONFIG SET {SETTING} no"), OK);
    run(&mut connection, "GET {foo}", &moved(FOO, &servers[1]));
    let name = format!("--{SETTING}");
    let server = start_server_with(&["--cluster-enabled", "yes", &name, "yes"], &[]);
    let mut connection = server.connect("started with it: ");
    run(&mut connection, &question, &shown("yes").concat());
}

#[test]
fn any_server_answers_for_all_keys() {
    let Some((_servers, mut connections)) = start() else {
        return;
    };
    let long = vec![b'x'; 3_000_000];
    for name in ["foo", "bar"] {
        let key = |text: &str| format!("{{{name}}}{text}");
        for connection in &mut connections {
            run(connection, &format!("SET {} 5", key("number")), OK);
            run(connection, &format!("INCR {}", key("number")), b":6\r\n");
            run(connection, &format!("GET {}", key("missing")), MISSING);
            ask(connection, &format!("DEL {}", key("list")));
            run(connection, &format!("RPUSH {} a b", key("list")), b":2\r\n");
            let listed = b"*2\r\n$1\r\na\r\n$1\r\nb\r\n";
            run(connection, &format!("LRANGE {} 0 -1", key("list")), listed);
            let wrong = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
            run(connection, &format!("GET {}", key("list")), wrong);
            let both = format!("MGET {} {}", key("number"), key("missing"));
            run(connection, &both, b"*2\r\n$1\r\n6\r\n$-1\r\n");
            let script = format!("EVAL return{{1,{{KEYS[1]}},false}} 1 {}", key("number"));
            let answer = [
                b"*3\r\n:1\r\n*1\r\n".to_vec(),
                bulk(key("number").as_bytes()),
            ];
            run(
                connection,
                &script,
                &[answer.concat(), b"$-1\r\n".to_vec()].concat(),
            );
            let long_key = key("long");
            connection.send(&request(&[b"SET", long_key.as_bytes(), &long]));
            connection.expect_reply(OK);
            connection.send(&request(&[b"GET", long_key.as_bytes()]));
            connection.expect_reply(&bulk(&long));
        }
    }
}

#[test]
fn replies_keep_their_order() {
    const COUNT: usize = 2000;
    let Some((_servers, mut connections)) = start() else {
        return;
    };
    let keys: Vec<_> = (0..COUNT).map(|number| format!("key:{number}")).collect();
    let sets = keys
        .iter()
        .map(|key| request(&[b"SET", key.as_bytes(), key.as_bytes()]));
    connections[0].send(&sets.collect::<Vec<_>>().concat());
    connections[0].expect_reply(&OK.repeat(COUNT));
    for connection in &mut connections {
        let gets = keys.iter().map(|key| request(&[b"GET", key.as_bytes()]));
        connection.send(&gets.collect::<Vec<_>>().concat());
        for key in &keys {
            connection.expect_reply(&bulk(key.as_bytes()));
        }
    }
    let counts = connections
        .iter_mut()
        .map(|connection| ask(connection, "DBSIZE"));
    let counts = counts.map(|count| count[1..].trim_end().parse::<usize>().unwrap());
    assert_eq!(counts.sum::<usize>(), COUNT);
}

#[test]
fn replies_have_the_protocol_of_the_client() {
    let Some((_servers, mut connections)) = start() else {
        return;
    };
    let first = &mut connections[0];
    run(first, "HSET {foo}hash field value", b":1\r\n");
    run(first, "ZADD {foo}scores 1.5 member", b":1\r\n");
    let fields = "$5\r\nfield\r\n$5\r\nvalue\r\n";
    run(
        first,
        "HGETALL {foo}hash",
        format!("*2\r\n{fields}").as_bytes(),
    );
    assert!(ask(first, "HELLO 3").starts_with('%'));
    run(
        first,
        "HGETALL {foo}hash",
        format!("%1\r\n{fields}").as_bytes(),
    );
    run(first, "GET {foo}missing", b"_\r\n");
    run(first, "ZSCORE {foo}scores member", b",1.5\r\n");
    assert!(ask(first, "HELLO 2").starts_with('*'));
    run(first, "GET {foo}missing", MISSING);
    run(first, "CLIENT REPLY SKIP", b"");
    run(first, "SET {foo} 1", b"");
    run(first, "GET {foo}", b"$1\r\n1\r\n");
}

#[test]
fn some_requests_are_still_sent_back() {
    let Some((servers, mut connections)) = start() else {
        return;
    };
    let moved = moved(FOO, &servers[1]);
    let first = &mut connections[0];
    let error = b"-CROSSSLOT Keys in request don't hash to the same slot\r\n";
    run(first, "MGET {foo} {bar}", error);
    for line in [
        "BLPOP {foo} 1",
        "WATCH {foo}",
        "SSUBSCRIBE {foo}",
        "XREAD BLOCK 10 STREAMS {foo} 0",
    ] {
        run(first, line, &moved);
    }
    run(first, "MULTI", OK);
    run(first, "SET {foo} 1", &moved);
    let error = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
    run(first, "EXEC", error);
    run(first, "CLIENT TRACKING on", OK);
    run(first, "GET {foo}", &moved);
    run(first, "CLIENT TRACKING off", OK);
    run(first, "GET {foo}", MISSING);
    run(first, "CLIENT CAPA redirect", OK);
    run(first, "GET {foo}", &moved);
}

#[test]
fn a_slot_that_moves_is_followed() {
    let Some((servers, mut connections)) = start() else {
        return;
    };
    let ids: Vec<_> = connections
        .iter_mut()
        .map(|connection| {
            ask(connection, "CLUSTER MYID")
                .split("\r\n")
                .nth(1)
                .unwrap()
                .to_string()
        })
        .collect();
    run(&mut connections[0], "SET {foo}stays 1", OK);
    let importing = format!("CLUSTER SETSLOT {FOO} IMPORTING {}", ids[1]);
    run(&mut connections[0], &importing, OK);
    let migrating = format!("CLUSTER SETSLOT {FOO} MIGRATING {}", ids[0]);
    run(&mut connections[1], &migrating, OK);
    for connection in &mut connections {
        run(connection, "GET {foo}stays", b"$1\r\n1\r\n");
        run(connection, "SET {foo}new 2", OK);
        run(connection, "GET {foo}new", b"$1\r\n2\r\n");
    }
    let asked = &mut servers[0].connect("asked: ");
    run(asked, "ASKING", OK);
    run(asked, "GET {foo}new", b"$1\r\n2\r\n");
}

#[test]
fn servers_that_point_at_each_other() {
    let Some((servers, mut connections)) = start() else {
        return;
    };
    let other = ask(&mut connections[0], "CLUSTER MYID");
    let other = other.split("\r\n").nth(1).unwrap();
    let line = format!("CLUSTER SETSLOT {FOO} NODE {other}");
    run(&mut connections[1], &line, OK);
    let sent_back = [moved(FOO, &servers[0]), moved(FOO, &servers[1])];
    let reply = ask(&mut connections[0], "GET {foo}").into_bytes();
    assert!(
        sent_back.contains(&reply) || reply == MISSING,
        "{}",
        String::from_utf8_lossy(&reply)
    );
}

#[test]
fn a_server_that_is_gone_or_silent() {
    let Some((servers, mut connections)) = start() else {
        return;
    };
    let first = &mut connections[0];
    run(first, "CONFIG SET cluster-require-full-coverage no", OK);
    run(first, "SET {foo} 1", OK);
    servers[1].pause();
    let error =
        b"-ERR No answer from the server of the hash slot, which may have run the command\r\n";
    first.send(&request(&[b"INCR", b"{foo}"]));
    first.expect_reply_within(error, LIMIT);
    servers[1].go_on();
    let deadline = Instant::now() + LIMIT;
    // The server may also have refused the request, if it still missed the others then.
    loop {
        let reply = ask(first, "GET {foo}");
        if ["$1\r\n1\r\n", "$1\r\n2\r\n"].contains(&reply.as_str()) {
            break;
        }
        assert!(Instant::now() < deadline, "{reply}");
        sleep(PAUSE);
    }
    servers[1].kill();
    run(
        first,
        "GET {foo}",
        b"-CLUSTERDOWN The server of the hash slot cannot be reached\r\n",
    );
    run(first, "PING", PONG);
    servers[1].start_again();
    let deadline = Instant::now() + LIMIT;
    while ask(first, "GET {foo}") != "$-1\r\n" {
        assert!(
            Instant::now() < deadline,
            "the other server is not reached again"
        );
        sleep(PAUSE);
    }
}

#[test]
fn servers_with_a_password_and_limited_users() {
    let bus_ports = [free_port().unwrap(), free_port().unwrap()];
    let servers = bus_ports.map(|port| {
        let port = port.to_string();
        let arguments = ["--cluster-enabled", "yes", "--cluster-port", &port];
        start_server_with(&arguments, &[("PASSWORD", "secret")])
    });
    let mut connections = servers.each_ref().map(|server| server.connect("server: "));
    for connection in &mut connections {
        run(connection, "AUTH secret", OK);
    }
    if is_valkey(&mut connections[0]) {
        return;
    }
    let [first, second] = &mut connections;
    run(first, "CLUSTER ADDSLOTSRANGE 0 8191", OK);
    run(second, "CLUSTER ADDSLOTSRANGE 8192 16383", OK);
    run(second, "CLUSTER SET-CONFIG-EPOCH 2", OK);
    let meet = format!(
        "CLUSTER MEET 127.0.0.1 {} {}",
        servers[1].port(),
        bus_ports[1]
    );
    run(first, &meet, OK);
    let deadline = Instant::now() + LIMIT;
    for connection in [&mut *first, second] {
        while !ask(connection, "CLUSTER INFO").contains("cluster_state:ok") {
            assert!(Instant::now() < deadline, "the cluster is not ready");
            sleep(PAUSE);
        }
    }
    run(first, &format!("CONFIG SET {SETTING} yes"), OK);
    run(first, "SET {foo}a 1", OK);
    run(first, "ACL SETUSER alice on nopass ~{foo}a +get", OK);
    let mut alice = servers[0].connect("alice: ");
    run(
        &mut alice,
        "GET {foo}a",
        b"-NOAUTH Authentication required.\r\n",
    );
    run(&mut alice, "AUTH alice any", OK);
    run(&mut alice, "GET {foo}a", b"$1\r\n1\r\n");
    run(
        &mut alice,
        "GET {foo}b",
        b"-NOPERM No permissions to access a key\r\n",
    );
    let error = b"-NOPERM User alice has no permissions to run the 'set' command\r\n";
    run(&mut alice, "SET {foo}a 2", error);
}
