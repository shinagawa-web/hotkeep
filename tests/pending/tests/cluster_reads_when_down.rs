use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, array, bulk, free_port, request, run};
use support::{start_cluster, start_cluster_with_replicas, start_server, start_server_with};

const NAME: &str = "cluster-allow-reads-when-down";
const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const QUEUED: &[u8] = b"+QUEUED\r\n";
const DOWN: &[u8] = b"-CLUSTERDOWN The cluster is down\r\n";
const ONLY_READS: &[u8] = b"-CLUSTERDOWN The cluster is down and only accepts read commands\r\n";
const NOT_SERVED: &[u8] = b"-CLUSTERDOWN Hash slot not served\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";

fn run_words(connection: &mut Connection, words: &[&str], reply: &[u8]) {
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    connection.send(&request(&words));
    connection.expect_reply(reply);
}

fn read_line(connection: &mut Connection) -> Vec<u8> {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    line
}

fn wait_for(connection: &mut Connection, line: &str, reply: &[u8]) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let start = Instant::now();
    loop {
        connection.send(&request(&words));
        let found = read_line(connection);
        if found == reply {
            return;
        }
        let shown = String::from_utf8_lossy(&found);
        assert!(
            start.elapsed() < PATIENCE,
            "{line} is answered with {shown}"
        );
        sleep(PAUSE);
    }
}

fn expect(server: &OwnServer, value: &str) {
    let line = format!("CONFIG GET {NAME}");
    run(&mut server.connect(""), &line, &array(&[NAME, value]));
}

fn start_down(arguments: &[&str]) -> (OwnServer, Connection) {
    let first = ["--cluster-enabled", "yes", "--cluster-config-file", "nodes"];
    let port = free_port().unwrap().to_string();
    let bus = ["--cluster-port", &*port];
    let server = start_server_with(&[&first[..], &bus, arguments].concat(), &[]);
    let mut connection = server.connect("down: ");
    run(&mut connection, "CLUSTER ADDSLOTSRANGE 0 16383", OK);
    wait_for(&mut connection, "SET b text", OK);
    run(&mut connection, "CLUSTER DELSLOTS 0", OK);
    wait_for(&mut connection, "SETNX b text", down_for(arguments));
    (server, connection)
}

fn down_for(arguments: &[&str]) -> &'static [u8] {
    [DOWN, ONLY_READS][usize::from(arguments.contains(&"yes"))]
}

#[test]
fn read_changed_and_written() {
    let server = start_server();
    let mut connection = server.connect("");
    expect(&server, "no");
    let start = "-ERR CONFIG SET failed (possibly related to argument";
    let error = format!("{start} '{NAME}') - argument must be 'yes' or 'no'\r\n");
    for wrong in ["maybe", "", "1"] {
        run_words(
            &mut connection,
            &["CONFIG", "SET", NAME, wrong],
            error.as_bytes(),
        );
    }
    run(&mut connection, &format!("CONFIG SET {NAME} YES"), OK);
    expect(&server, "yes");
    expect(
        &start_server_with(&[&format!("--{NAME}"), "yes"], &[]),
        "yes",
    );

    let port = free_port().unwrap();
    let file = std::env::temp_dir().join(format!("hotkeep-reads-when-down-{port}"));
    fs::write(&file, format!("{NAME} yes\n")).unwrap();
    let server = start_server_with(&[file.to_str().unwrap()], &[]);
    expect(&server, "yes");
    let mut connection = server.connect("");
    for (value, count) in [("no", 0), ("yes", 1)] {
        run(&mut connection, &format!("CONFIG SET {NAME} {value}"), OK);
        run(&mut connection, "CONFIG REWRITE", OK);
        let text = fs::read_to_string(&file).unwrap();
        let line = format!("{NAME} yes");
        assert_eq!(text.lines().filter(|one| *one == line).count(), count);
    }
    fs::remove_file(&file).unwrap();
}

#[test]
fn only_reads_are_answered_while_the_cluster_is_down() {
    let (_server, mut connection) = start_down(&[&format!("--{NAME}"), "yes"]);
    let connection = &mut connection;
    for (line, reply) in [
        ("GET b", &*bulk(b"text")),
        ("MGET b b", &array(&["text", "text"])),
        ("EXISTS b", b":1\r\n"),
        ("TOUCH b", b":1\r\n"),
        ("WATCH b", OK),
        ("SET b other", ONLY_READS),
        ("DEL b", ONLY_READS),
        ("GETEX b", ONLY_READS),
        ("SORT b", ONLY_READS),
        ("BLPOP b 0", ONLY_READS),
        ("MSET b 1 {b} 2", ONLY_READS),
        ("MULTI", OK),
        ("GET b", QUEUED),
        ("EXEC", &[b"*1\r\n", &*bulk(b"text")].concat()),
        ("MULTI", OK),
        ("SET b other", ONLY_READS),
        ("EXEC", ABORTED),
        ("CLUSTER DELSLOTS 3300", OK),
    ] {
        run(connection, line, reply);
    }
    wait_for(connection, "GET b", NOT_SERVED);
    run(connection, "SET b other", NOT_SERVED);
    run(connection, "CLUSTER ADDSLOTS 3300", OK);
    run(connection, &format!("CONFIG SET {NAME} no"), OK);
    run(connection, "GET b", DOWN);
    run(connection, "SET b other", DOWN);
    run(connection, &format!("CONFIG SET {NAME} yes"), OK);
    run(connection, "CLUSTER ADDSLOTS 0", OK);
    wait_for(connection, "SET b other", OK);
}

#[test]
fn scripts_may_only_read_while_the_cluster_is_down() {
    let (_server, mut connection) = start_down(&[&format!("--{NAME}"), "yes"]);
    let connection = &mut connection;
    let read = "return redis.call('get',KEYS[1])";
    let change = "return redis.pcall('set',KEYS[1],'other')";
    let refused = b"-ERR Can not execute a write command 'set' while the cluster is down and \
        readonly\r\n";
    run_words(connection, &["EVAL", read, "1", "b"], &bulk(b"text"));
    run_words(connection, &["EVAL_RO", read, "1", "b"], &bulk(b"text"));
    run_words(connection, &["EVAL", change, "1", "b"], refused);
    let declared = format!("#!lua\n{read}");
    run_words(connection, &["EVAL", &declared, "1", "b"], ONLY_READS);
    let declared = format!("#!lua flags=no-writes\n{read}");
    run_words(connection, &["EVAL", &declared, "1", "b"], &bulk(b"text"));
    run(connection, "GET b", &bulk(b"text"));
    run(connection, &format!("CONFIG SET {NAME} no"), OK);
    run_words(connection, &["EVAL", read, "1", "b"], DOWN);
    let hidden = "return redis.pcall('get','b')";
    let refused = b"-ERR Can not execute a command 'get' while the cluster is down\r\n";
    run_words(connection, &["EVAL", hidden, "0"], refused);
}

#[test]
fn keys_of_other_servers_are_pointed_to_while_the_cluster_is_down() {
    let servers = start_cluster(2);
    let mut connection = servers[0].connect("down: ");
    let connection = &mut connection;
    let moved = format!("-MOVED 12182 127.0.0.1:{}\r\n", servers[1].port());
    run(connection, &format!("CONFIG SET {NAME} yes"), OK);
    run(connection, "SET b text", OK);
    run(connection, "CLUSTER DELSLOTS 5061", OK);
    wait_for(connection, "SETNX b text", ONLY_READS);
    run(connection, "GET b", &bulk(b"text"));
    run(connection, "GET foo", moved.as_bytes());
    run(connection, "SET foo text", ONLY_READS);
}

#[test]
fn a_server_without_most_of_the_others_is_read() {
    let mut servers = start_cluster(3);
    let mut connection = servers[0].connect("alone: ");
    let connection = &mut connection;
    run(
        connection,
        "CONFIG SET cluster-require-full-coverage no",
        OK,
    );
    run(connection, "SET b text", OK);
    servers.truncate(1);
    wait_for(connection, "SET b text", DOWN);
    wait_for(connection, "EXISTS b", DOWN);
    run(connection, &format!("CONFIG SET {NAME} yes"), OK);
    run(connection, "GET b", &bulk(b"text"));
    run(connection, "SET b other", ONLY_READS);
}

#[test]
fn a_replica_is_read_while_the_cluster_is_down() {
    let mut servers = start_cluster_with_replicas(1, &[0]);
    let mut primary = servers[0].connect("primary: ");
    let mut replica = servers[1].connect("replica: ");
    run(&mut primary, "SET b text", OK);
    run(&mut replica, &format!("CONFIG SET {NAME} yes"), OK);
    run(&mut replica, "READONLY", OK);
    wait_for(&mut replica, "EXISTS b", b":1\r\n");
    let moved = format!("-MOVED 3300 127.0.0.1:{}\r\n", servers[0].port());
    drop(servers.remove(0));
    wait_for(&mut replica, "SET b other", ONLY_READS);
    run(&mut replica, "GET b", &bulk(b"text"));
    run(&mut replica, "GET {b}1", MISSING);
    run(&mut replica, "READWRITE", OK);
    run(&mut replica, "GET b", moved.as_bytes());
}
