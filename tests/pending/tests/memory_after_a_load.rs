use support::{Connection, OK, OwnServer, bulk, key, padded, request, run, start_server};

const ROUNDS: usize = 4;
const SIZES: [usize; 9] = [4500, 5500, 6500, 7500, 9000, 11_000, 13_000, 18_000, 30_000];
const TOGETHER: usize = 24;
const MOST_LEFT: usize = 3 << 19;

fn used_memory(connection: &mut Connection) -> usize {
    connection.send(&request(&[b"INFO", b"memory"]));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length: usize = start.trim_end()[1..].parse().unwrap();
    let text = connection.receive_exactly(length + 2);
    let text = String::from_utf8(text).unwrap();
    let mut lines = text.lines();
    let used = lines.find_map(|line| line.strip_prefix("used_memory:"));
    used.unwrap().parse().unwrap()
}

fn load(server: &OwnServer) {
    let mut connection = server.connect("the one that writes");
    for size in SIZES.repeat(ROUNDS) {
        let keys: Vec<_> = (0..TOGETHER).map(|number| key("large", number)).collect();
        let value = padded(0, size);
        let sets = keys.iter().map(|key| request(&[b"SET", key, &value]));
        connection.send(&sets.collect::<Vec<_>>().concat());
        connection.expect_reply(&OK.repeat(TOGETHER));
        let gets = keys.iter().map(|key| request(&[b"GET", key]));
        connection.send(&gets.collect::<Vec<_>>().concat());
        connection.expect_reply(&bulk(&value).repeat(TOGETHER));
        let removals = keys.iter().map(|key| request(&[b"DEL", key]));
        connection.send(&removals.collect::<Vec<_>>().concat());
        connection.expect_reply(&b":1\r\n".repeat(TOGETHER));
    }
}

#[test]
fn little_memory_stays_after_large_values_are_removed() {
    let server = start_server();
    let mut connection = server.connect("the one that asks");
    let before = used_memory(&mut connection);
    load(&server);
    run(&mut connection, "FLUSHALL", OK);
    let left = used_memory(&mut connection).saturating_sub(before);
    assert!(left < MOST_LEFT, "{left} bytes stay after the load");
}
