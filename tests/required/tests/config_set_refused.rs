use support::{Connection, OK, array, connect, limit_open_files, request, run, start_server};

const SETTINGS: &[[&str; 3]] = &[
    ["maxmemory", "104857600", "x"],
    ["maxmemory-policy", "allkeys-lru", "x"],
    ["notify-keyspace-events", "AKE", "?"],
    ["priority-subnets", "10.0.0.0/8", "x"],
    ["lua-time-limit", "4321", "x"],
    ["maxclients", "500", "0"],
    ["latency-monitor-threshold", "55", "-1"],
    ["slowlog-max-len", "9", "x"],
    ["slowlog-log-slower-than", "77", "-2"],
    ["hotkeys-top-k", "5", "1001"],
    ["masteruser", "somebody", ""],
];
const IMMUTABLE: &str = "can't set immutable config";

fn read(connection: &mut Connection, name: &str) -> Vec<u8> {
    connection.send(&request(&[b"CONFIG", b"GET", name.as_bytes()]));
    let mut reply = connection.receive_exactly(b"*2\r\n$".len());
    let mut lines = 0;
    while lines < 4 {
        let byte = connection.receive_exactly(1)[0];
        lines += usize::from(byte == b'\n');
        reply.push(byte);
    }
    reply
}

fn set(connection: &mut Connection, pairs: &[[&str; 2]]) -> String {
    let words = ["CONFIG", "SET"]
        .into_iter()
        .chain(pairs.iter().flatten().copied());
    let words: Vec<_> = words.map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut reply = String::new();
    while !reply.ends_with("\r\n") {
        reply.push(connection.receive_exactly(1)[0].into());
    }
    reply
}

fn read_all(connection: &mut Connection) -> Vec<Vec<u8>> {
    let names = SETTINGS.iter().map(|[name, ..]| *name);
    names.map(|name| read(connection, name)).collect()
}

fn refused(name: &str, reason: &str) -> String {
    format!("-ERR CONFIG SET failed (possibly related to argument '{name}') - {reason}\r\n")
}

#[test]
fn a_refused_setting_leaves_all_others_as_they_were() {
    let server = start_server();
    let mut connection = server.connect("settings: ");
    let before = read_all(&mut connection);
    for [name, _, wrong] in SETTINGS.iter().filter(|[.., wrong]| !wrong.is_empty()) {
        let others = SETTINGS.iter().filter(|[other, ..]| other != name);
        let others: Vec<_> = others.map(|[other, value, _]| [*other, *value]).collect();
        for place in [0, others.len() / 2, others.len()] {
            let mut pairs = others.clone();
            pairs.insert(place, [*name, *wrong]);
            let reply = set(&mut connection, &pairs);
            let start =
                format!("-ERR CONFIG SET failed (possibly related to argument '{name}') - ");
            assert!(reply.starts_with(&start), "{name} at {place}: {reply}");
            assert_eq!(read_all(&mut connection), before, "{name} at {place}");
        }
    }
    let pairs: Vec<_> = SETTINGS
        .iter()
        .map(|[name, value, _]| [*name, *value])
        .collect();
    assert_eq!(set(&mut connection, &pairs).as_bytes(), OK);
    for [name, value, _] in SETTINGS {
        let wanted = array(&[name.as_bytes(), value.as_bytes()]);
        run(&mut connection, &format!("CONFIG GET {name}"), &wanted);
    }
}

#[test]
fn a_limit_of_clients_that_cannot_be_reached_changes_nothing() {
    limit_open_files(4000);
    let mut connection = connect("clients: ");
    let before = read_all(&mut connection);
    let pairs = [
        ["maxmemory", "104857600"],
        ["requirepass", "secret"],
        ["maxclients", "2000000"],
        ["notify-keyspace-events", "KEA"],
    ];
    let reply = set(&mut connection, &pairs);
    let start = refused("maxclients", "The operating system is not able");
    assert!(reply.starts_with(start.trim_end()), "{reply}");
    assert_eq!(read_all(&mut connection), before);
    let mut other = connect("clients: ");
    run(&mut other, "PING", b"+PONG\r\n");
}

#[test]
fn settings_of_the_start_cannot_change() {
    let server = start_server();
    let mut connection = server.connect("start: ");
    let before = read(&mut connection, "maxmemory");
    for (name, reason) in [
        ("databases", IMMUTABLE),
        ("DATABASES", IMMUTABLE),
        ("cluster-databases", IMMUTABLE),
        ("dir", "can't set protected config"),
    ] {
        for pairs in [
            vec![[name, "3"]],
            vec![[name, "3"], ["maxmemory", "104857600"]],
            vec![["maxmemory", "x"], [name, "3"], [name, "4"]],
        ] {
            assert_eq!(set(&mut connection, &pairs), refused(name, reason));
        }
    }
    assert_eq!(read(&mut connection, "maxmemory"), before);
}

#[test]
fn the_error_has_the_name_that_was_given() {
    let server = start_server();
    let mut connection = server.connect("names: ");
    let reason = "argument couldn't be parsed into an integer";
    for name in ["lua-time-limit", "LUA-Time-Limit", "busy-reply-threshold"] {
        let reply = set(&mut connection, &[["maxmemory", "104857600"], [name, "x"]]);
        assert_eq!(reply, refused(&name.to_lowercase(), reason));
    }
}
