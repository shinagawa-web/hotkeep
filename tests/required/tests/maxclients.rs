use std::sync::Barrier;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, array, bulk, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const REFUSED: &str = "-ERR max number of clients reached\r\n";
const PONG: &[u8] = b"+PONG\r\n";
const ONE: &[u8] = b":1\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";

fn read_text(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn id(connection: &mut Connection) -> String {
    let line = read_text(connection, "CLIENT INFO");
    let mut fields = line.split(' ');
    let id = fields.find_map(|field| field.strip_prefix("id="));
    id.expect(&line).into()
}

fn connected(connection: &mut Connection) -> usize {
    let text = read_text(connection, "INFO clients");
    let mut lines = text.lines();
    let count = lines.find_map(|line| line.strip_prefix("connected_clients:"));
    count.expect(&text).parse().unwrap()
}

fn wait_for_connected(connection: &mut Connection, wanted: usize) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let found = connected(connection);
        if found == wanted {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{found} clients are connected, not {wanted}"
        );
        sleep(PAUSE);
    }
}

fn set_limit(connection: &mut Connection, limit: usize) {
    run(connection, &format!("CONFIG SET maxclients {limit}"), OK);
}

fn start(count: usize, limit: usize) -> (OwnServer, Vec<Connection>) {
    let server = start_server();
    let mut connections: Vec<_> = (0..count).map(|_| enter(&server)).collect();
    wait_for_connected(&mut connections[0], count);
    set_limit(&mut connections[0], limit);
    (server, connections)
}

fn enter(server: &OwnServer) -> Connection {
    let mut connection = server.connect("let in: ");
    run(&mut connection, "PING", PONG);
    connection
}

fn enter_when_free(server: &OwnServer) -> Connection {
    let deadline = Instant::now() + LIMIT;
    loop {
        let mut connection = server.connect("waits for a place: ");
        if connection.is_answered() {
            return connection;
        }
        assert!(Instant::now() < deadline, "no place is free");
        sleep(PAUSE);
    }
}

fn expect_refused(server: &OwnServer) {
    let (received, closed) = server.connect("refused: ").receive_for(LIMIT);
    assert_eq!(String::from_utf8(received).unwrap(), REFUSED);
    assert!(closed, "the connection is still open");
}

fn expect_all_answered(connections: &mut [Connection]) {
    for connection in connections {
        run(connection, "PING", PONG);
    }
}

fn is_refused(connection: &mut Connection, refused: &AtomicUsize, expected: usize) -> bool {
    let deadline = Instant::now() + LIMIT;
    let mut received = Vec::new();
    while refused.load(Ordering::SeqCst) < expected && Instant::now() < deadline {
        let (more, closed) = connection.receive_for(PAUSE);
        received.extend(more);
        if closed {
            assert_eq!(String::from_utf8(received).unwrap(), REFUSED);
            refused.fetch_add(1, Ordering::SeqCst);
            return true;
        }
    }
    false
}

fn open_at_the_same_time(server: &OwnServer, count: usize, places: usize) -> Vec<Connection> {
    let barrier = Barrier::new(count);
    let refused = AtomicUsize::new(0);
    let mut open: Vec<_> = scope(|scope| {
        let threads: Vec<_> = (0..count)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    let mut connection = server.connect("one of many: ");
                    let ended = is_refused(&mut connection, &refused, count - places);
                    (!ended).then_some(connection)
                })
            })
            .collect();
        let results = threads.into_iter().map(|thread| thread.join().unwrap());
        results.flatten().collect()
    });
    assert_eq!(open.len(), places, "let in out of {count}");
    expect_all_answered(&mut open);
    open
}

#[test]
fn a_connection_over_the_limit_is_refused() {
    let (server, mut connections) = start(3, 3);
    for _ in 0..5 {
        expect_refused(&server);
    }
    expect_all_answered(&mut connections);
}

#[test]
fn the_last_place_can_be_used() {
    let (server, mut connections) = start(2, 4);
    connections.push(enter(&server));
    connections.push(enter(&server));
    expect_refused(&server);
    expect_all_answered(&mut connections);
}

#[test]
fn open_connections_go_on() {
    let (server, mut connections) = start(4, 4);
    let [writer, waiting, subscriber, transaction] = &mut connections[..] else {
        unreachable!()
    };
    waiting.send(&request(&[b"BLPOP", b"list", b"0"]));
    let subscribed = b"*3\r\n$9\r\nsubscribe\r\n$1\r\nc\r\n:1\r\n";
    run(subscriber, "SUBSCRIBE c", subscribed);
    run(transaction, "MULTI", OK);
    run(transaction, "SET key v", QUEUED);
    for _ in 0..3 {
        expect_refused(&server);
    }
    run(writer, "RPUSH list a", ONE);
    waiting.expect_reply(&array(&[&b"list"[..], b"a"]));
    run(writer, "PUBLISH c hello", ONE);
    subscriber.expect_reply(&array(&[&b"message"[..], b"c", b"hello"]));
    run(transaction, "EXEC", b"*1\r\n+OK\r\n");
    run(writer, "GET key", &bulk(b"v"));
}

#[test]
fn a_command_of_a_refused_connection_is_not_executed() {
    let (server, mut connections) = start(1, 1);
    for _ in 0..10 {
        let mut refused = server.connect("refused: ");
        refused.send_if_taken(&request(&[b"SET", b"key", b"v"]));
        let (received, closed) = refused.receive_for(LIMIT);
        let received = String::from_utf8(received).unwrap();
        assert!(REFUSED.starts_with(&received), "received {received:?}");
        assert!(closed, "the connection is still open");
        run(&mut connections[0], "GET key", MISSING);
    }
}

#[test]
fn a_place_is_free_after_a_client_leaves() {
    let (server, mut connections) = start(3, 3);
    for _ in 0..5 {
        expect_refused(&server);
        connections.pop();
        connections.push(enter_when_free(&server));
        expect_refused(&server);
        expect_all_answered(&mut connections);
    }
}

#[test]
fn a_place_is_free_after_quit_and_after_a_reset() {
    let (server, mut connections) = start(3, 3);
    let mut quits = connections.pop().unwrap();
    run(&mut quits, "QUIT", OK);
    connections.push(enter_when_free(&server));
    expect_refused(&server);
    let mut resets = connections.pop().unwrap();
    resets.send(&request(&[b"PING"]));
    resets.receive_exactly(1);
    drop(resets);
    connections.push(enter_when_free(&server));
    expect_refused(&server);
    expect_all_answered(&mut connections);
}

#[test]
fn a_place_is_free_after_client_kill() {
    let (server, mut connections) = start(3, 3);
    for _ in 0..3 {
        expect_refused(&server);
        let mut killed = connections.pop().unwrap();
        let id = id(&mut killed);
        run(&mut connections[0], &format!("CLIENT KILL ID {id}"), ONE);
        let (received, closed) = killed.receive_for(LIMIT);
        assert!(received.is_empty() && closed, "the client is not ended");
        connections.push(enter_when_free(&server));
        expect_refused(&server);
        expect_all_answered(&mut connections);
    }
}

#[test]
fn a_limit_below_the_open_connections_closes_none() {
    let (server, mut connections) = start(6, 2);
    expect_refused(&server);
    expect_all_answered(&mut connections);
    connections.truncate(3);
    wait_for_connected(&mut connections[0], 3);
    expect_refused(&server);
    connections.truncate(2);
    wait_for_connected(&mut connections[0], 2);
    expect_refused(&server);
    connections.truncate(1);
    connections.push(enter_when_free(&server));
    expect_refused(&server);
    expect_all_answered(&mut connections);
}

#[test]
fn a_higher_limit_lets_new_connections_in() {
    let (server, mut connections) = start(2, 2);
    expect_refused(&server);
    set_limit(&mut connections[1], 4);
    connections.push(enter(&server));
    connections.push(enter(&server));
    expect_refused(&server);
    expect_all_answered(&mut connections);
}

#[test]
fn exactly_the_limit_is_let_in_when_many_connect_at_the_same_time() {
    let (server, mut connections) = start(1, 50);
    for _ in 0..3 {
        let open = open_at_the_same_time(&server, 200, 49);
        wait_for_connected(&mut connections[0], 50);
        expect_refused(&server);
        drop(open);
        wait_for_connected(&mut connections[0], 1);
    }
}

#[test]
fn the_count_is_right_after_many_came_and_left() {
    let (server, mut connections) = start(1, 10);
    scope(|scope| {
        for _ in 0..16 {
            scope.spawn(|| {
                for _ in 0..50 {
                    server.connect("comes and leaves: ").is_answered();
                }
            });
        }
    });
    wait_for_connected(&mut connections[0], 1);
    drop(open_at_the_same_time(&server, 60, 9));
    wait_for_connected(&mut connections[0], 1);
    expect_all_answered(&mut connections);
}
