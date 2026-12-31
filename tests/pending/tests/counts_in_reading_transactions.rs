use std::thread::scope;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, exchange, key, request, run, start_server};

const TOGETHER: usize = 400;
const WORK: Duration = Duration::from_millis(1000);
const QUEUED: &[u8] = b"+QUEUED\r\n";

fn receive_number(connection: &mut Connection) -> usize {
    let mut line = connection.receive_exactly(4);
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let number = str::from_utf8(&line[1..line.len() - 2]).unwrap();
    number.parse().unwrap()
}

fn begin(connection: &mut Connection, lines: &[&str]) {
    run(connection, "MULTI", OK);
    for line in lines {
        run(connection, line, QUEUED);
    }
    connection.send(&request(&[b"EXEC"]));
    connection.expect_reply(format!("*{}\r\n", lines.len()).as_bytes());
}

fn change_together(server: &OwnServer, end: Instant) {
    let mut connection = server.connect("a client that writes many keys: ");
    let keys: Vec<_> = (0..TOGETHER)
        .map(|number| key("together", number))
        .collect();
    let pairs = keys.iter().flat_map(|key| [&key[..], b"value"]);
    let set: Vec<_> = [&b"MSET"[..]].into_iter().chain(pairs).collect();
    let keys = keys.iter().map(Vec::as_slice);
    let delete: Vec<_> = [&b"DEL"[..]].into_iter().chain(keys).collect();
    while Instant::now() < end {
        exchange(&mut connection, &request(&set), OK);
        connection.send(&request(&delete));
        assert_eq!(receive_number(&mut connection), TOGETHER);
    }
}

fn count_together(server: &OwnServer, end: Instant) {
    let mut connection = server.connect("a client that counts: ");
    let last = String::from_utf8(key("together", TOGETHER - 1)).unwrap();
    let exists = format!("EXISTS {last}");
    while Instant::now() < end {
        begin(&mut connection, &["DBSIZE", &exists, "DBSIZE"]);
        let [before, found, after] = [(); 3].map(|()| receive_number(&mut connection));
        assert_eq!([before, after], [found * TOGETHER; 2]);
    }
}

#[test]
fn counts_next_to_a_writer() {
    let server = start_server();
    let end = Instant::now() + WORK;
    scope(|scope| {
        scope.spawn(|| change_together(&server, end));
        for _ in 0..2 {
            scope.spawn(|| count_together(&server, end));
        }
    });
}

#[test]
fn counts_of_two_databases_and_with_ending_keys() {
    let server = start_server();
    let mut connection = server.connect("a client: ");
    run(&mut connection, "MSET one 1 two 2", OK);
    let lines = ["DBSIZE", "SELECT 1", "DBSIZE", "SELECT 0", "DBSIZE"];
    let lists = [&["DBSIZE"][..], &["DBSIZE", "DBSIZE"]];
    for more in ["SET three 3", "SET three 3 EX 5000", "SET three 3"] {
        run(&mut connection, more, OK);
        for list in lists {
            begin(&mut connection, list);
            for _ in list {
                connection.expect_reply(b":3\r\n");
            }
        }
        begin(&mut connection, &lines);
        for reply in [&b":3\r\n"[..], OK, b":0\r\n", OK, b":3\r\n"] {
            connection.expect_reply(reply);
        }
    }
}
