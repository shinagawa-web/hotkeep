use support::{Connection, OK, request, run, start_server};

const FENCE: &str = "fence";

// A command, then the names of the events it makes for the key.
const COUNTERS: &[(&str, &str)] = &[
    ("INCREX key BYINT 5", "incrby"),
    ("INCREX key BYFLOAT 1", "incrbyfloat"),
    ("INCREX key BYINT 1 EX 100", "incrby expire"),
    ("INCREX key BYINT 1 PERSIST", "incrby persist"),
    ("INCREX key BYINT 1 PERSIST", "incrby"),
];

const PAST: &[(&str, &str)] = &[
    ("HSET key a 1 b 2 c 3", "hset"),
    ("HGETEX key PXAT 1 FIELDS 1 a", "hexpired"),
    ("HSETEX key PXAT 1 FIELDS 1 b 1", "hset hexpire hexpired"),
    ("HEXPIREAT key 1 FIELDS 1 c", "hexpired del"),
    ("HSET key a 1", "hset"),
    ("HGETEX key EX 0 FIELDS 1 a", "hexpired del"),
    ("HSET key a 1", "hset"),
    (
        "HSETEX key PX 0 FIELDS 2 a 1 b 2",
        "hset hexpire hexpired del",
    ),
];

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().to_string()
}

fn receive_channel(connection: &mut Connection) -> String {
    assert_eq!(receive_line(connection), "*4");
    let words = [(); 4].map(|()| {
        receive_line(connection);
        receive_line(connection)
    });
    words[2].clone()
}

fn check(lines: &[(&str, &str)]) {
    let server = start_server();
    let [mut client, mut listener] = ["client: ", "listener: "].map(|name| server.connect(name));
    run(&mut client, "CONFIG SET notify-keyspace-events EA", OK);
    listener.send(&request(&[b"PSUBSCRIBE", b"*"]));
    listener.expect_reply(b"*3\r\n$10\r\npsubscribe\r\n$1\r\n*\r\n:1\r\n");
    let mut wrong = Vec::new();
    for (line, expected) in lines {
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        client.send(&request(&words));
        client.send(&request(&[b"PUBLISH", FENCE.as_bytes(), b"text"]));
        let channels = std::iter::from_fn(|| Some(receive_channel(&mut listener)));
        let channels = channels.take_while(|channel| channel != FENCE);
        let names: Vec<_> = channels
            .map(|channel| channel.replace("__keyevent@0__:", ""))
            .collect();
        if names.join(" ") != *expected {
            wrong.push(format!("{line}: {names:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn counters_with_options() {
    check(COUNTERS);
}

#[test]
fn fields_that_end_in_the_past() {
    check(PAST);
}
