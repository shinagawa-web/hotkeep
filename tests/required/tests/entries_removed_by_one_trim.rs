use support::{Connection, OK, request, run, start_server};

const FILL: &[u8] = b"for i = 1, tonumber(ARGV[1]) do \
    redis.call('XADD', KEYS[1], i .. '-0', 'f', 'v') end return 1";

fn number(connection: &mut Connection, line: &str) -> usize {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let reply = String::from_utf8(reply).unwrap();
    let digits = reply.trim_end().strip_prefix(':');
    digits.expect(&reply).parse().unwrap()
}

#[test]
fn a_trim_removes_up_to_a_hundred_parts() {
    let server = start_server();
    let mut connection = server.connect("trims: ");
    for (entries, count, removed) in [
        ("1", "102", 100..=100),
        ("3", "400", 300..=300),
        ("50", "6000", 5000..=5000),
        ("0", "15000", 9000..=10000),
    ] {
        let line = format!("CONFIG SET stream-node-max-entries {entries}");
        run(&mut connection, &line, OK);
        connection.send(&request(&[b"EVAL", FILL, b"1", b"key", count.as_bytes()]));
        connection.expect_reply(b":1\r\n");
        let first = number(&mut connection, "XTRIM key MAXLEN ~ 1");
        assert!(removed.contains(&first), "{entries}: {first}");
        let length = number(&mut connection, "XLEN key");
        assert_eq!(length, count.parse::<usize>().unwrap() - first);
        let rest = number(&mut connection, "XTRIM key MAXLEN ~ 1 LIMIT 0");
        assert!(rest > 0, "{entries}");
        run(&mut connection, "DEL key", b":1\r\n");
    }
}
