use std::io::Write;

use support::start_cluster_with_replicas;
use support::{Connection, OK, OwnServer, exchange, request, run, start_cluster};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const LAST: usize = 16_383;

fn start() -> (OwnServer, Connection) {
    let server = start_cluster(1).remove(0);
    let connection = server.connect("first: ");
    (server, connection)
}

fn show(head: &str, counts: impl ExactSizeIterator<Item = (usize, usize)>) -> Vec<u8> {
    let mut reply = format!("*{}\r\n", counts.len()).into_bytes();
    for (slot, count) in counts {
        write!(
            reply,
            "*2\r\n:{slot}\r\n{head}\r\n$9\r\nkey-count\r\n:{count}\r\n"
        )
        .unwrap();
    }
    reply
}

fn expect(connection: &mut Connection, words: &str, counts: &[(usize, usize)]) {
    let reply = show("*2", counts.iter().copied());
    run(connection, &format!("CLUSTER SLOT-STATS {words}"), &reply);
}

fn fill(connection: &mut Connection) {
    for key in ["bar", "{bar}2", "{bar}3", "foo", "{foo}2", "hello"] {
        run(connection, &format!("SET {key} value"), OK);
    }
}

#[test]
fn a_range_of_slots() {
    let (_server, mut connection) = start();
    expect(&mut connection, "SLOTSRANGE 7 7", &[(7, 0)]);
    fill(&mut connection);
    let counts = [(5060, 0), (5061, 3), (5062, 0)];
    expect(&mut connection, "SLOTSRANGE 5060 5062", &counts);
    expect(&mut connection, "slotsrange 12182 12182", &[(12182, 2)]);
    run(&mut connection, "DEL bar", b":1\r\n");
    expect(&mut connection, "SLOTSRANGE 5061 5061", &[(5061, 2)]);
    run(&mut connection, "FLUSHALL", OK);
    let reply = show("*2", (0..LAST + 1).map(|slot| (slot, 0)));
    let line = format!("CLUSTER SLOT-STATS SLOTSRANGE 0 {LAST}");
    run(&mut connection, &line, &reply);
}

#[test]
fn slots_that_the_server_does_not_own_are_left_out() {
    let servers = start_cluster(2);
    let [mut first, mut second] = [0, 1].map(|number| servers[number].connect("server: "));
    expect(&mut first, "SLOTSRANGE 8190 8193", &[(8190, 0), (8191, 0)]);
    expect(&mut second, "SLOTSRANGE 8190 8193", &[(8192, 0), (8193, 0)]);
    expect(&mut second, "SLOTSRANGE 1 2", &[]);
    expect(&mut second, "ORDERBY key-count LIMIT 1", &[(8192, 0)]);
    run(&mut first, "CLUSTER DELSLOTS 8190", OK);
    expect(&mut first, "SLOTSRANGE 8190 8193", &[(8191, 0)]);
}

#[test]
fn slots_in_order_of_their_keys() {
    let (_server, mut connection) = start();
    fill(&mut connection);
    let most = [(5061, 3), (12182, 2), (866, 1), (0, 0), (1, 0)];
    let least = [(0, 0), (1, 0), (2, 0)];
    for (words, counts) in [
        ("LIMIT 5", &most[..]),
        ("DESC LIMIT 4", &most[..4]),
        ("LIMIT 1 DESC", &most[..1]),
        ("limit 2 desc", &most[..2]),
        ("ASC LIMIT 3", &least),
        ("LIMIT 1 asc", &least[..1]),
    ] {
        let words = format!("ORDERBY key-count {words}");
        expect(&mut connection, &words, counts);
    }
    expect(&mut connection, "orderby KEY-COUNT LIMIT 1", &most[..1]);
    let others = |slot: &usize| ![866, 5061, 12182].contains(slot);
    let others = (0..LAST + 1).filter(others).map(|slot| (slot, 0));
    let ends = [(866, 1), (12182, 2), (5061, 3)];
    let all: Vec<_> = others.chain(ends).collect();
    let reply = show("*2", all.into_iter());
    let line = "CLUSTER SLOT-STATS ORDERBY key-count ASC";
    run(&mut connection, line, &reply);
}

#[test]
fn wrong_words() {
    let (_server, mut connection) = start();
    let limit = "Limit has to lie in between 1 and 16384 (maximum number of slots).";
    let twice = "Multiple filters of the same type are disallowed.";
    let length = "wrong number of arguments for 'cluster|slot-stats' command";
    let unknown = "unknown subcommand or wrong number of arguments for 'SLOT-STATS'. \
        Try CLUSTER HELP.";
    let metric = "Unrecognized sort metric for ORDERBY.";
    let slot = "Invalid or out of range slot";
    for (words, error) in [
        ("SLOTSRANGE", length),
        ("SLOTSRANGE 1", unknown),
        ("SLOTSRANGE 1 2 3", unknown),
        ("NOPE 1", unknown),
        ("NOPE 1 2", unknown),
        ("SLOTSRANGE x 1", slot),
        ("SLOTSRANGE 1 x", slot),
        ("SLOTSRANGE -1 1", slot),
        ("SLOTSRANGE 1 16384", slot),
        (
            "SLOTSRANGE 2 1",
            "Start slot number 2 is greater than end slot number 1",
        ),
        ("ORDERBY nope", metric),
        ("ORDERBY nope LIMIT x", metric),
        ("ORDERBY cpu-usec", metric),
        ("ORDERBY memory-bytes", metric),
        ("ORDERBY network-bytes-in", metric),
        ("ORDERBY network-bytes-out LIMIT 1", metric),
        ("ORDERBY key-count NOPE", "syntax error"),
        ("ORDERBY key-count LIMIT", "syntax error"),
        ("ORDERBY key-count LIMIT 1 LIMIT", "syntax error"),
        ("ORDERBY key-count LIMIT 0", limit),
        ("ORDERBY key-count LIMIT 16385", limit),
        ("ORDERBY key-count LIMIT x", limit),
        ("ORDERBY key-count LIMIT -1 NOPE", limit),
        ("ORDERBY key-count LIMIT 1 LIMIT 2", twice),
        ("ORDERBY key-count LIMIT 1 LIMIT x", limit),
        ("ORDERBY key-count ASC DESC", twice),
        ("ORDERBY key-count DESC DESC NOPE", twice),
    ] {
        let error = format!("-ERR {error}\r\n");
        let line = format!("CLUSTER SLOT-STATS {words}");
        run(&mut connection, &line, error.as_bytes());
    }
    let error = format!("-ERR {}\r\n", unknown.replace("SLOT-STATS", "slot-Stats"));
    run(
        &mut connection,
        "cluster slot-Stats nope 1",
        error.as_bytes(),
    );
}

#[test]
fn a_map_for_the_third_protocol() {
    let (_server, mut connection) = start();
    fill(&mut connection);
    let words = ["HELLO", "3"].map(str::as_bytes);
    connection.send(&request(&words));
    connection.send(&request(&[b"PING"]));
    let mut received = Vec::new();
    while !received.ends_with(b"+PONG\r\n") {
        received.extend(connection.receive_exactly(1));
    }
    let reply = show("%1", [(5061, 3)].into_iter());
    let line = "CLUSTER SLOT-STATS SLOTSRANGE 5061 5061";
    run(&mut connection, line, &reply);
}

#[test]
fn inside_of_transactions_and_scripts() {
    let (_server, mut connection) = start();
    let line = "CLUSTER SLOT-STATS ORDERBY key-count LIMIT 1";
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "SET bar value", QUEUED);
    run(&mut connection, line, QUEUED);
    let shown = show("*2", [(5061, 1)].into_iter());
    let reply = [b"*2\r\n+OK\r\n", &shown[..]].concat();
    run(&mut connection, "EXEC", &reply);
    let text = b"return redis.call('CLUSTER','SLOT-STATS','SLOTSRANGE','5061','5061')";
    for name in [&b"EVAL"[..], b"EVAL_RO"] {
        exchange(&mut connection, &request(&[name, text, b"0"]), &shown);
    }
}

#[test]
fn a_replica_shows_the_slots_of_its_primary() {
    let servers = start_cluster_with_replicas(2, &[0]);
    let [mut primary, mut replica] = [0, 2].map(|number| servers[number].connect("server: "));
    run(&mut primary, "SET bar value", OK);
    run(&mut primary, "WAIT 1 10000", b":1\r\n");
    expect(
        &mut replica,
        "SLOTSRANGE 5060 5061",
        &[(5060, 0), (5061, 1)],
    );
    expect(&mut replica, "SLOTSRANGE 9000 9001", &[]);
}
