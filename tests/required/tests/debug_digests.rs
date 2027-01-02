use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, OwnServer, request, run, start_server_with};

const NOTHING: &str = "+0000000000000000000000000000000000000000";

fn start() -> (OwnServer, Connection) {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let connection = server.connect("");
    (server, connection)
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    line.truncate(line.len() - 2);
    String::from_utf8(line).unwrap()
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    read_line(connection)
}

fn whole(connection: &mut Connection) -> String {
    let digest = ask(connection, "DEBUG DIGEST");
    expect_digest(&digest);
    digest
}

fn digest(connection: &mut Connection, key: &str) -> String {
    assert_eq!(ask(connection, &format!("DEBUG DIGEST-VALUE {key}")), "*1");
    let digest = read_line(connection);
    expect_digest(&digest);
    digest
}

fn expect_digest(digest: &str) {
    let digits = digest.strip_prefix('+').expect(digest);
    let are_digits = digits
        .bytes()
        .all(|digit| b"0123456789abcdef".contains(&digit));
    assert!(digits.len() == 40 && are_digits, "{digest}");
}

fn fill(connection: &mut Connection, lines: &[&str]) {
    for line in lines {
        let reply = ask(connection, line);
        assert!(!reply.starts_with('-'), "{line}: {reply}");
        if reply.starts_with('$') {
            read_line(connection);
        }
    }
}

fn expect_same(lines: &[&str]) {
    let (_server, mut connection) = start();
    fill(&mut connection, lines);
    let one = digest(&mut connection, "one");
    assert_ne!(one, NOTHING);
    assert_eq!(digest(&mut connection, "two"), one, "{lines:?}");
}

fn expect_all_different(lines: &[&str]) {
    let (_server, mut connection) = start();
    let mut digests = vec![NOTHING.to_string()];
    for line in lines {
        run(&mut connection, "FLUSHALL", OK);
        fill(&mut connection, &[line]);
        let digest = digest(&mut connection, "one");
        assert!(!digests.contains(&digest), "{line}");
        digests.push(digest);
    }
}

fn numbers(command: &str, key: &str, numbers: impl Iterator<Item = usize>, end: &str) -> String {
    let words = numbers.map(|number| format!(" {number}{end}"));
    format!("{command} {key}{}", words.collect::<String>())
}

#[test]
fn a_missing_key_gives_zeros() {
    let (_server, mut connection) = start();
    assert_eq!(digest(&mut connection, "missing"), NOTHING);
    assert_eq!(whole(&mut connection), NOTHING);
    run(&mut connection, "DEBUG DIGEST-VALUE", b"*0\r\n");
}

#[test]
fn many_keys_give_a_digest_each() {
    let (_server, mut connection) = start();
    fill(&mut connection, &["SET a 1", "SET b 2"]);
    let (a, b) = (digest(&mut connection, "a"), digest(&mut connection, "b"));
    let reply = format!("*4\r\n{a}\r\n{NOTHING}\r\n{b}\r\n{a}\r\n");
    run(
        &mut connection,
        "DEBUG DIGEST-VALUE a none b a",
        reply.as_bytes(),
    );
}

#[test]
fn equal_texts_and_lists() {
    expect_same(&["SET one 12", "SET two 1", "APPEND two 2"]);
    expect_same(&["RPUSH one a b c", "LPUSH two c b", "LPUSH two a"]);
}

#[test]
fn sets_in_another_order_and_form() {
    expect_same(&["SADD one a b c", "SADD two c b a"]);
    let ascending = numbers("SADD", "one", 0..600, "");
    let descending = numbers("SADD", "two", (0..600).rev(), "");
    expect_same(&[&ascending, &descending]);
    expect_same(&[&ascending, "SADD two text", &descending, "SREM two text"]);
    let long = format!("SADD two {}", "x".repeat(100));
    let removed = long.replace("SADD", "SREM");
    expect_same(&["SADD one 1 2 a", &long, "SADD two a 2 1", &removed]);
}

#[test]
fn hashes_in_another_order_and_form() {
    let long = "x".repeat(100);
    let (added, removed) = (format!("HSET two {long} v"), format!("HDEL two {long}"));
    expect_same(&["HSET one a 1 b 2", "HSET two b 2 a 1"]);
    expect_same(&["HSET one a 1 b 2", &added, "HSET two b 2 a 1", &removed]);
}

#[test]
fn sorted_sets_in_another_order_and_form() {
    let long = "x".repeat(100);
    let (added, removed) = (format!("ZADD two 1 {long}"), format!("ZREM two {long}"));
    expect_same(&["ZADD one 1 a 2.5 b", "ZADD two 2.5 b 1 a"]);
    expect_same(&["ZADD one 1 a 2.5 b", &added, "ZADD two 2.5 b 1 a", &removed]);
    expect_same(&["ZADD one 0 a", "ZADD two -0 a"]);
}

#[test]
fn path_hashes_in_another_order() {
    expect_same(&[
        "PHSET one p FIELDS 2 a 1 b 2",
        "PHSET one q FIELDS 1 a 1",
        "PHSET two q FIELDS 1 a 1",
        "PHSET two p FIELDS 2 b 2 a 1",
    ]);
}

#[test]
fn streams_count_only_by_their_entries() {
    expect_same(&[
        "XADD one 1-1 a b c d",
        "XADD one 1-2 a b",
        "XADD two 1-1 a b c d",
        "XADD two 1-2 a b",
        "XGROUP CREATE two group 0",
    ]);
}

#[test]
fn other_values_give_other_digests() {
    expect_all_different(&[
        "SET one 1",
        "SET one 2",
        "SET one 12",
        "RPUSH one 1",
        "SADD one 1",
    ]);
    expect_all_different(&[
        "RPUSH one a b",
        "RPUSH one b a",
        "RPUSH one ab",
        "SADD one a b",
    ]);
    expect_all_different(&[
        "SADD one ab c",
        "SADD one a bc",
        "HSET one ab c",
        "HSET one a bc",
    ]);
    expect_all_different(&["HSET one a 1 b 2", "HSET one a 2 b 1", "HSET one a 1"]);
    expect_all_different(&["ZADD one 1 a 2 b", "ZADD one 2 a 1 b", "ZADD one 1 a"]);
    expect_all_different(&["XADD one 1-1 a b", "XADD one 1-2 a b", "XADD one 1-1 a c"]);
    expect_all_different(&[
        "PHSET one p FIELDS 1 a 1",
        "PHSET one q FIELDS 1 a 1",
        "PHSET one p FIELDS 1 b 1",
        "PHSET one p FIELDS 1 a 2",
    ]);
}

#[test]
fn an_expiry_counts_but_not_its_time() {
    let (_server, mut connection) = start();
    fill(&mut connection, &["SET a 1"]);
    let without = [digest(&mut connection, "a"), whole(&mut connection)];
    fill(&mut connection, &["EXPIRE a 1000"]);
    let with = [digest(&mut connection, "a"), whole(&mut connection)];
    assert!(with[0] != without[0] && with[1] != without[1]);
    fill(&mut connection, &["EXPIRE a 2000"]);
    assert_eq!([digest(&mut connection, "a"), whole(&mut connection)], with);
    fill(&mut connection, &["PERSIST a"]);
    assert_eq!(
        [digest(&mut connection, "a"), whole(&mut connection)],
        without
    );
}

#[test]
fn an_expiry_of_a_field_does_not_count() {
    let (_server, mut connection) = start();
    fill(&mut connection, &["HSET a f 1 g 2"]);
    let before = [digest(&mut connection, "a"), whole(&mut connection)];
    run(
        &mut connection,
        "HEXPIRE a 1000 FIELDS 1 f",
        b"*1\r\n:1\r\n",
    );
    assert_eq!(
        [digest(&mut connection, "a"), whole(&mut connection)],
        before
    );
}

#[test]
fn an_ended_key_counts_until_it_is_removed() {
    let (_server, mut connection) = start();
    fill(
        &mut connection,
        &["DEBUG SET-ACTIVE-EXPIRE 0", "SET a 1 PX 20"],
    );
    let before = [digest(&mut connection, "a"), whole(&mut connection)];
    sleep(Duration::from_millis(40));
    assert_eq!(
        [digest(&mut connection, "a"), whole(&mut connection)],
        before
    );
    fill(&mut connection, &["DEL a"]);
    assert_eq!(whole(&mut connection), NOTHING);
}

#[test]
fn the_digest_of_the_whole_data_covers_names_and_databases() {
    let (_server, mut connection) = start();
    let steps = ["SET a 1", "SET b 2", "SADD c 1 2"];
    fill(&mut connection, &steps);
    let first = whole(&mut connection);
    run(&mut connection, "FLUSHALL", OK);
    steps
        .iter()
        .rev()
        .for_each(|line| fill(&mut connection, &[line]));
    assert_eq!(whole(&mut connection), first);
    fill(&mut connection, &["RENAME a d"]);
    let renamed = whole(&mut connection);
    fill(&mut connection, &["RENAME d a", "MOVE a 3"]);
    let moved = whole(&mut connection);
    assert!(renamed != first && moved != first && moved != renamed);
    fill(&mut connection, &["SELECT 3"]);
    assert_eq!(whole(&mut connection), moved);
}

#[test]
fn digests_in_a_transaction() {
    let (_server, mut connection) = start();
    fill(
        &mut connection,
        &["SELECT 3", "SET a 1", "SELECT 0", "SET a 1"],
    );
    let all = whole(&mut connection);
    let one = digest(&mut connection, "a");
    fill(
        &mut connection,
        &["MULTI", "DEBUG DIGEST", "DEBUG DIGEST-VALUE a"],
    );
    let reply = format!("*2\r\n{all}\r\n*1\r\n{one}\r\n");
    run(&mut connection, "EXEC", reply.as_bytes());
}
