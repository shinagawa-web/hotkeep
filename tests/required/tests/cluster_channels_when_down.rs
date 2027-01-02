use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, array, free_port, request, run};
use support::{start_cluster, start_server, start_server_with};

const NAME: &str = "cluster-allow-pubsubshard-when-down";
const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const QUEUED: &[u8] = b"+QUEUED\r\n";
const DOWN: &[u8] = b"-CLUSTERDOWN The cluster is down\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";

fn run_words(connection: &mut Connection, words: &[&str], reply: &[u8]) {
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    connection.send(&request(&words));
    connection.expect_reply(reply);
}

fn wait_for(connection: &mut Connection, line: &str, reply: &[u8]) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let start = Instant::now();
    loop {
        connection.send(&request(&words));
        let mut found = Vec::new();
        while !found.ends_with(b"\r\n") {
            found.extend(connection.receive_exactly(1));
        }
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

fn told(word: &str, channel: &str, count: usize) -> Vec<u8> {
    let length = word.len();
    let size = channel.len();
    format!("*3\r\n${length}\r\n{word}\r\n${size}\r\n{channel}\r\n:{count}\r\n").into_bytes()
}

#[test]
fn read_changed_and_written() {
    let server = start_server();
    let mut connection = server.connect("");
    expect(&server, "yes");
    let start = "-ERR CONFIG SET failed (possibly related to argument";
    let error = format!("{start} '{NAME}') - argument must be 'yes' or 'no'\r\n");
    for wrong in ["maybe", "", "1"] {
        run_words(
            &mut connection,
            &["CONFIG", "SET", NAME, wrong],
            error.as_bytes(),
        );
    }
    run(&mut connection, &format!("CONFIG SET {NAME} NO"), OK);
    expect(&server, "no");
    expect(&start_server_with(&[&format!("--{NAME}"), "no"], &[]), "no");

    let port = free_port().unwrap();
    let file = std::env::temp_dir().join(format!("hotkeep-channels-when-down-{port}"));
    fs::write(&file, format!("{NAME} no\n")).unwrap();
    let server = start_server_with(&[file.to_str().unwrap()], &[]);
    expect(&server, "no");
    let mut connection = server.connect("");
    for (value, count) in [("yes", 0), ("no", 1)] {
        run(&mut connection, &format!("CONFIG SET {NAME} {value}"), OK);
        run(&mut connection, "CONFIG REWRITE", OK);
        let text = fs::read_to_string(&file).unwrap();
        let line = format!("{NAME} no");
        assert_eq!(text.lines().filter(|one| *one == line).count(), count);
    }
    fs::remove_file(&file).unwrap();
}

#[test]
fn channels_of_shards_are_refused_while_the_cluster_is_down() {
    let servers = start_cluster(2);
    let mut connection = servers[0].connect("down: ");
    let connection = &mut connection;
    let mut listener = servers[0].connect("listener: ");
    let listener = &mut listener;
    let moved = format!("-MOVED 12182 127.0.0.1:{}\r\n", servers[1].port());
    run(connection, &format!("CONFIG SET {NAME} no"), OK);
    run(connection, "SPUBLISH b text", b":0\r\n");
    run(listener, "SSUBSCRIBE b", &told("ssubscribe", "b", 1));
    run(connection, "CLUSTER DELSLOTS 5061", OK);
    wait_for(connection, "GET b", DOWN);
    run(connection, "SPUBLISH b text", DOWN);
    run(connection, "SPUBLISH foo text", DOWN);
    run(connection, "PUBLISH b text", b":0\r\n");
    let hidden = "return redis.pcall('spublish','b','text')";
    let refused = b"-ERR Can not execute a command 'spublish' while the cluster is down\r\n";
    run_words(connection, &["EVAL", hidden, "0"], refused);
    run(connection, "MULTI", OK);
    run(connection, "SPUBLISH b text", DOWN);
    run(connection, "EXEC", ABORTED);
    run(listener, "SUNSUBSCRIBE b", DOWN);
    run(listener, "SSUBSCRIBE {b}1", DOWN);
    run(connection, &format!("CONFIG SET {NAME} yes"), OK);
    run(connection, "MULTI", OK);
    run(connection, "SPUBLISH b text", QUEUED);
    run(connection, &format!("CONFIG SET {NAME} no"), QUEUED);
    run(connection, "EXEC", b"*2\r\n:1\r\n+OK\r\n");
    listener.expect_reply(&array(&["smessage", "b", "text"]));
    run(listener, "SUNSUBSCRIBE", &told("sunsubscribe", "b", 0));
    run(connection, &format!("CONFIG SET {NAME} yes"), OK);
    run(connection, "SPUBLISH b text", b":0\r\n");
    run(connection, "SPUBLISH foo text", moved.as_bytes());
    run(connection, "GET b", DOWN);
}

#[test]
fn channels_of_a_server_without_most_of_the_others() {
    let mut servers = start_cluster(3);
    let mut connection = servers[0].connect("alone: ");
    let connection = &mut connection;
    run(
        connection,
        "CONFIG SET cluster-require-full-coverage no",
        OK,
    );
    servers.truncate(1);
    wait_for(connection, "EXISTS b", DOWN);
    run(connection, "SPUBLISH b text", b":0\r\n");
    run(connection, &format!("CONFIG SET {NAME} no"), OK);
    run(connection, "SPUBLISH b text", DOWN);
    run(connection, "SSUBSCRIBE b", DOWN);
}
