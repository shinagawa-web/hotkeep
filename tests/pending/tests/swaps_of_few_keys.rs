use support::{Connection, OK, OwnServer, bulk, exchange, get, key, request, run, start_server};

const MANY: usize = 5000;
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"*-1\r\n";
const ONE: &[u8] = b":1\r\n";
const DONE: &[u8] = b"*1\r\n+PONG\r\n";

fn connect(server: &OwnServer, database: usize) -> Connection {
    let mut connection = server.connect(&format!("a client of database {database}: "));
    run(&mut connection, &format!("SELECT {database}"), OK);
    connection
}

fn set_numbered(connection: &mut Connection, name: &str, count: usize) {
    let keys: Vec<_> = (0..count).map(|number| key(name, number)).collect();
    let pairs = keys.iter().flat_map(|key| [&key[..], b"value"]);
    let words: Vec<_> = [&b"MSET"[..]].into_iter().chain(pairs).collect();
    exchange(connection, &request(&words), OK);
}

fn expect_keys(connection: &mut Connection, counts: [(usize, usize, usize); 2]) {
    for (database, keys, ending) in counts {
        run(connection, &format!("SELECT {database}"), OK);
        run(connection, "DBSIZE", format!(":{keys}\r\n").as_bytes());
        connection.send(&request(&[b"INFO", b"keyspace"]));
        let mut line = connection.receive_exactly(4);
        while !line.ends_with(b"\r\n") {
            line.extend(connection.receive_exactly(1));
        }
        let length: usize = str::from_utf8(&line[1..line.len() - 2])
            .unwrap()
            .parse()
            .unwrap();
        let text = String::from_utf8(connection.receive_exactly(length + 2)).unwrap();
        let shown = format!("db{database}:keys={keys},expires={ending},");
        assert!(text.contains(&shown), "no {shown} in {text}");
    }
}

fn swap_and_count(server: &OwnServer, one: (usize, usize), other: (usize, usize)) {
    let mut connection = connect(server, 0);
    expect_keys(&mut connection, [(1, one.0, one.1), (2, other.0, other.1)]);
    run(&mut connection, "SWAPDB 1 2", OK);
    expect_keys(&mut connection, [(1, other.0, other.1), (2, one.0, one.1)]);
    run(&mut connection, "SWAPDB 2 1", OK);
    expect_keys(&mut connection, [(1, one.0, one.1), (2, other.0, other.1)]);
}

#[test]
fn counts_after_swaps() {
    let server = start_server();
    let [mut first, mut second] = [1, 2].map(|database| connect(&server, database));
    set_numbered(&mut first, "first", 10);
    set_numbered(&mut second, "second", 3);
    swap_and_count(&server, (10, 0), (3, 0));
    run(&mut second, "HSET hash field value", ONE);
    run(
        &mut second,
        "HEXPIRE hash 5000 FIELDS 1 field",
        b"*1\r\n:1\r\n",
    );
    swap_and_count(&server, (10, 0), (4, 0));
    run(&mut first, "SET ending value EX 5000", OK);
    swap_and_count(&server, (11, 1), (4, 0));
    run(&mut first, "DEL ending", ONE);
    run(&mut second, "DEL hash", ONE);
    set_numbered(&mut first, "first", MANY);
    swap_and_count(&server, (MANY, 0), (3, 0));
}

#[test]
fn watched_and_awaited_keys_after_swaps() {
    let server = start_server();
    let [mut first, mut second] = [1, 2].map(|database| connect(&server, database));
    let mut waiting = connect(&server, 1);
    run(&mut second, "SET name two", OK);
    for (watched, reply) in [("name", ABORTED), ("name", ABORTED), ("missing", DONE)] {
        run(&mut first, &format!("WATCH {watched}"), OK);
        run(&mut second, "SWAPDB 1 2", OK);
        run(&mut first, "MULTI", OK);
        run(&mut first, "PING", QUEUED);
        run(&mut first, "EXEC", reply);
    }
    get(&mut first, b"name", &bulk(b"two"));
    waiting.send(&request(&[b"BLPOP", b"list", b"0"]));
    run(&mut second, "RPUSH list value", ONE);
    run(&mut second, "SWAPDB 1 2", OK);
    waiting.expect_reply(b"*2\r\n$4\r\nlist\r\n$5\r\nvalue\r\n");
}
