use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_cluster_with_replicas, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);

fn read_text(connection: &mut Connection, words: &[&[u8]]) -> String {
    connection.send(&request(words));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn information(connection: &mut Connection) -> String {
    read_text(connection, &[b"INFO", b"everything"])
}

fn find<'a>(text: &'a str, name: &str) -> &'a str {
    let mut fields = text.lines().filter_map(|line| line.split_once(':'));
    let found = fields.find(|(field, _)| *field == name);
    found.unwrap_or_else(|| panic!("no {name} in {text}")).1
}

fn number(text: &str, name: &str) -> i64 {
    let value = find(text, name);
    let number = value.parse();
    number.unwrap_or_else(|_| panic!("{name} is {value:?}"))
}

const NO_NAME: &str = "0000000000000000000000000000000000000000";
const SYNCS: [&str; 3] = ["sync_full", "sync_partial_ok", "sync_partial_err"];
const FAILED: [&str; 2] = ["cluster_nodes_fail", "cluster_voting_nodes_fail"];
const SUSPECTED: [&str; 2] = ["cluster_nodes_pfail", "cluster_voting_nodes_pfail"];

fn wait_for(
    connection: &mut Connection,
    words: &[&[u8]],
    names: &[&str],
    wanted: &[i64],
) -> String {
    let deadline = Instant::now() + LIMIT;
    loop {
        let text = read_text(connection, words);
        let found: Vec<_> = names.iter().map(|name| number(&text, name)).collect();
        if found == wanted {
            return text;
        }
        assert!(
            Instant::now() < deadline,
            "{names:?} are not {wanted:?}: {text}"
        );
        sleep(PAUSE);
    }
}

fn expect_syncs(connection: &mut Connection, wanted: [i64; 3]) {
    wait_for(connection, &[b"INFO", b"stats"], &SYNCS, &wanted);
}

fn ask(server: &OwnServer, words: &[&[u8]], start: &[u8]) -> Connection {
    let mut connection = server.connect("replica: ");
    connection.send(&request(words));
    connection.expect_reply(start);
    connection
}

#[test]
fn syncs_are_counted() {
    let server = start_server();
    let connection = &mut server.connect("");
    expect_syncs(connection, [0; 3]);
    let first = ask(&server, &[b"PSYNC", b"?", b"-1"], b"+FULLRESYNC ");
    expect_syncs(connection, [1, 0, 0]);
    drop(first);
    let replication: [&[u8]; 2] = [b"INFO", b"replication"];
    wait_for(connection, &replication, &["connected_slaves"], &[0]);
    run(connection, "SET key value", OK);
    let text = information(connection);
    let name = find(&text, "master_replid").as_bytes();
    let _second = ask(&server, &[b"PSYNC", name, b"1"], b"+CONTINUE\r\n");
    expect_syncs(connection, [1, 1, 0]);
    let _third = ask(&server, &[b"PSYNC", &[b'a'; 40], b"1"], b"+FULLRESYNC ");
    expect_syncs(connection, [2, 1, 1]);
    let _fourth = ask(&server, &[b"SYNC"], b"");
    expect_syncs(connection, [3, 1, 1]);
    run(connection, "CONFIG RESETSTAT", OK);
    expect_syncs(connection, [0; 3]);
}

#[test]
fn a_replica_is_counted() {
    let servers = [start_server(), start_server()];
    let [primary, replica] = &mut [0, 1].map(|number: usize| servers[number].connect(""));
    let port = servers[0].port();
    run(replica, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
    let deadline = Instant::now() + LIMIT;
    while find(&information(replica), "master_link_status") != "up" {
        assert!(Instant::now() < deadline, "no link");
        sleep(PAUSE);
    }
    assert!(number(&information(primary), "sync_full") > 0);
    assert_eq!(number(&information(replica), "sync_full"), 0);
}

#[test]
fn the_list_of_changes() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "CONFIG SET repl-backlog-size 2mb", OK);
    let names = [
        "repl_backlog_active",
        "repl_backlog_size",
        "repl_backlog_first_byte_offset",
        "repl_backlog_histlen",
    ];
    let text = information(connection);
    assert_eq!(names.map(|name| number(&text, name)), [0, 2 << 20, 0, 0]);
    assert_eq!(find(&text, "master_replid2"), NO_NAME);
    assert_eq!(number(&text, "second_repl_offset"), -1);
    let _replica = ask(&server, &[b"PSYNC", b"?", b"-1"], b"+FULLRESYNC ");
    let mut last = 0;
    for _ in 0..3 {
        run(connection, "SET key value", OK);
        let text = information(connection);
        let [is_on, size, first, length] = names.map(|name| number(&text, name));
        assert_eq!([is_on, size, first], [1, 2 << 20, 1], "{text}");
        assert!(length > last, "{text}");
        assert_eq!(number(&text, "master_repl_offset"), length, "{text}");
        assert!(number(&text, "mem_replication_backlog") > 0, "{text}");
        last = length;
    }
    let value = vec![b'x'; 1 << 20];
    for _ in 0..4 {
        connection.send(&request(&[b"SET", b"key", &value]));
        connection.expect_reply(OK);
    }
    let text = information(connection);
    let [_, _, first, length] = names.map(|name| number(&text, name));
    assert!(first > 1 || length > 4 << 20, "{text}");
    assert_eq!(number(&text, "master_repl_offset"), first + length - 1);
}

#[test]
fn failed_nodes_are_counted() {
    let servers = start_cluster_with_replicas(3, &[0]);
    let connection = &mut servers[0].connect("");
    let all = [SUSPECTED, FAILED].concat();
    let words: [&[u8]; 2] = [b"CLUSTER", b"INFO"];
    wait_for(connection, &words, &all, &[0; 4]);
    servers[3].kill();
    wait_for(connection, &words, &all, &[0, 0, 1, 0]);
    servers[2].kill();
    wait_for(connection, &words, &all, &[0, 0, 2, 1]);
}
