use std::thread::scope;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, exchange, key, request, run, start_server};

const TOGETHER: usize = 400;
const ALONE: usize = 40;
const COUNTING: usize = 3;
const WORK: Duration = Duration::from_millis(1000);

fn receive_number(connection: &mut Connection) -> usize {
    let mut line = connection.receive_exactly(4);
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let number = str::from_utf8(&line[1..line.len() - 2]).unwrap();
    number.parse().unwrap()
}

fn transaction(lines: &[&str]) -> (Vec<u8>, Vec<u8>) {
    let mut requests = request(&[b"MULTI"]);
    for line in lines {
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        requests.extend(request(&words));
    }
    requests.extend(request(&[b"EXEC"]));
    let queued = "+QUEUED\r\n".repeat(lines.len());
    let start = format!("+OK\r\n{queued}*{}\r\n", lines.len());
    (requests, start.into_bytes())
}

fn change_together(server: &OwnServer, database: usize, end: Instant) {
    let mut connection = server.connect("a client that writes many keys: ");
    run(&mut connection, &format!("SELECT {database}"), OK);
    let name = format!("together-{database}");
    let keys: Vec<_> = (0..TOGETHER).map(|number| key(&name, number)).collect();
    let pairs = keys.iter().flat_map(|key| [&key[..], b"value"]);
    let set: Vec<_> = [&b"MSET"[..]].into_iter().chain(pairs).collect();
    let keys = keys.iter().map(Vec::as_slice);
    let delete: Vec<_> = [&b"DEL"[..]].into_iter().chain(keys).collect();
    while Instant::now() < end {
        exchange(&mut connection, &request(&set), OK);
        connection.send(&request(&delete));
        receive_number(&mut connection);
    }
}

fn change_alone(server: &OwnServer, database: usize, end: Instant) {
    let mut connection = server.connect("a client that writes single keys: ");
    run(&mut connection, &format!("SELECT {database}"), OK);
    while Instant::now() < end {
        for number in 0..ALONE {
            let line = format!("SET alone-{database}-{number} value");
            run(&mut connection, &line, OK);
        }
        for number in 0..ALONE {
            connection.send(&request(&[
                b"DEL",
                format!("alone-{database}-{number}").as_bytes(),
            ]));
            receive_number(&mut connection);
        }
    }
}

fn count_with_own_key(server: &OwnServer, client: usize, end: Instant) {
    let mut connection = server.connect("a client that counts: ");
    let own = [format!("SET own-{client} 1"), format!("DEL own-{client}")];
    let (requests, start) = transaction(&["DBSIZE", &own[0], "DBSIZE", &own[1], "DBSIZE"]);
    while Instant::now() < end {
        exchange(&mut connection, &requests, &start);
        let before = receive_number(&mut connection);
        connection.expect_reply(OK);
        let between = receive_number(&mut connection);
        connection.expect_reply(b":1\r\n");
        let after = receive_number(&mut connection);
        assert_eq!([between, after], [before + 1, before]);
        assert_eq!(before % TOGETHER, 0, "{before} keys: a command half done");
    }
}

fn swap(server: &OwnServer, end: Instant) {
    let mut connection = server.connect("the client that swaps: ");
    while Instant::now() < end {
        run(&mut connection, "SWAPDB 1 2", OK);
    }
}

fn find_mark(server: &OwnServer, end: Instant) {
    let mut connection = server.connect("a client that looks for the mark: ");
    let lines = ["SELECT 1", "EXISTS mark", "SELECT 2", "EXISTS mark"];
    let (requests, start) = transaction(&lines);
    while Instant::now() < end {
        exchange(&mut connection, &requests, &start);
        let found = [(); 2].map(|()| {
            connection.expect_reply(OK);
            receive_number(&mut connection)
        });
        assert_eq!(found[0] + found[1], 1, "the mark is there {found:?} times");
    }
}

fn expect_right_counts(server: &OwnServer) {
    let mut connection = server.connect("a client that counts at the end: ");
    for database in [1, 2] {
        run(&mut connection, &format!("SELECT {database}"), OK);
        connection.send(&request(&[b"DBSIZE"]));
        let size = receive_number(&mut connection);
        connection.send(&request(&[
            b"EVAL",
            b"return #redis.call('KEYS', '*')",
            b"0",
        ]));
        assert_eq!(receive_number(&mut connection), size);
        connection.send(&request(&[b"INFO", b"keyspace"]));
        let length = receive_number(&mut connection);
        let text = connection.receive_exactly(length + 2);
        let shown = format!("db{database}:keys={size},");
        let is_shown = String::from_utf8(text).unwrap().contains(&shown);
        assert_eq!(is_shown, size > 0, "INFO shows another count than {size}");
    }
}

#[test]
fn dbsize_next_to_writers() {
    let server = start_server();
    let end = Instant::now() + WORK;
    scope(|scope| {
        scope.spawn(|| change_together(&server, 0, end));
        for client in 0..COUNTING {
            let server = &server;
            scope.spawn(move || count_with_own_key(server, client, end));
        }
    });
}

#[test]
fn swaps_next_to_writers() {
    let server = start_server();
    let mut connection = server.connect("the client that sets the mark: ");
    run(&mut connection, "SELECT 1", OK);
    run(&mut connection, "SET mark value", OK);
    let end = Instant::now() + WORK;
    scope(|scope| {
        for database in [1, 2] {
            let server = &server;
            scope.spawn(move || change_together(server, database, end));
            scope.spawn(move || change_alone(server, database, end));
        }
        scope.spawn(|| swap(&server, end));
        scope.spawn(|| find_mark(&server, end));
    });
    expect_right_counts(&server);
}
