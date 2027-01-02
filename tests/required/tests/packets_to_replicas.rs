use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::linux::net::TcpStreamExt;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, OwnServer, array, bulk, free_port, launch_server, request, run, start_server,
    start_server_with,
};

const NAME: &str = "repl-disable-tcp-nodelay";
const ROUNDS: usize = 11;
const SHORT: Duration = Duration::from_millis(20);

fn set(connection: &mut Connection, value: &str) {
    connection.send(&request(&[
        b"CONFIG",
        b"SET",
        NAME.as_bytes(),
        value.as_bytes(),
    ]));
}

fn expect(connection: &mut Connection, value: &str) {
    run(
        connection,
        &format!("CONFIG GET {NAME}"),
        &array(&[NAME, value]),
    );
}

fn refuse(connection: &mut Connection, value: &str, reason: &str) {
    set(connection, value);
    let start = "-ERR CONFIG SET failed (possibly related to argument";
    let error = format!("{start} '{NAME}') - {reason}\r\n");
    connection.expect_reply(error.as_bytes());
}

fn expect_description(connection: &mut Connection, kind: &str, flags: &[&str], range: &[&str]) {
    let count = 6 + range.len().min(2);
    let mut wanted = format!("*1\r\n*{count}\r\n").into_bytes();
    for text in ["name", NAME, "type", kind, "flags"] {
        wanted.extend(bulk(text.as_bytes()));
    }
    wanted.extend(array(flags));
    if !range.is_empty() {
        wanted.extend([bulk(b"range"), array(range)].concat());
    }
    run(connection, &format!("CONFIG INFO {NAME}"), &wanted);
}

fn ends_at_once(value: &str) {
    let server = launch_server(free_port().unwrap(), &[&format!("--{NAME}"), value], &[]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Some(status) = server.ended() {
            assert!(!status.success(), "{value}");
            return;
        }
        sleep(Duration::from_millis(5));
    }
    panic!("the server starts with {value:?}");
}

fn with_file(value: &str, steps: impl FnOnce(&mut Connection, &dyn Fn(&str))) {
    let name = format!("hotkeep-{NAME}-{}", free_port().unwrap());
    let folder = std::env::temp_dir().join(name);
    fs::create_dir(&folder).unwrap();
    let file = folder.join("main.conf");
    fs::write(&file, format!("{NAME} {value}\n")).unwrap();
    let server = start_server_with(&[file.to_str().unwrap()], &[]);
    let connection = &mut server.connect("");
    steps(connection, &|wanted| {
        run(&mut server.connect("writer: "), "CONFIG REWRITE", OK);
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.starts_with(&format!("{NAME} {wanted}\n")), "{text}");
    });
    fs::remove_dir_all(&folder).unwrap();
}

struct Replica(BufReader<TcpStream>);

impl Replica {
    fn ask(server: &OwnServer, line: &str) -> Replica {
        let mut stream = TcpStream::connect(("127.0.0.1", server.port())).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream.write_all(format!("{line}\r\n").as_bytes()).unwrap();
        Replica(BufReader::new(stream))
    }

    fn read_line(&mut self) -> String {
        let mut line = String::new();
        while line.trim().is_empty() {
            line.clear();
            assert!(
                self.0.read_line(&mut line).unwrap() > 0,
                "the server hangs up"
            );
        }
        line.trim().into()
    }

    fn read_copy(&mut self) {
        let length = self.read_line()[1..].parse::<usize>().unwrap();
        self.0.read_exact(&mut vec![0; length]).unwrap();
    }

    fn wait_for(&mut self, text: &str) {
        while self.read_line() != text {}
    }
}

/// How long the second of two changes is on its way while the first is not confirmed.
fn measure(server: &OwnServer, replica: &mut Replica) -> Duration {
    let connection = &mut server.connect("");
    run(connection, "SET key start", OK);
    replica.wait_for("start");
    let mut times = Vec::new();
    for round in 0..ROUNDS {
        sleep(Duration::from_millis(50));
        replica.0.get_ref().set_quickack(false).unwrap();
        run(connection, &format!("SET key first{round}"), OK);
        replica.wait_for(&format!("first{round}"));
        let start = Instant::now();
        run(connection, &format!("SET key second{round}"), OK);
        replica.wait_for(&format!("second{round}"));
        times.push(start.elapsed());
    }
    times.sort();
    times[ROUNDS / 2]
}

#[test]
fn small_changes_wait_for_each_other_when_chosen() {
    let server = start_server();
    let connection = &mut server.connect("");
    for (value, is_slow) in [("no", false), ("yes", true), ("no", false)] {
        set(connection, value);
        connection.expect_reply(OK);
        for line in ["SYNC", "PSYNC ? -1"] {
            let mut replica = Replica::ask(&server, line);
            if line != "SYNC" {
                assert!(replica.read_line().starts_with("+FULLRESYNC "));
            }
            replica.read_copy();
            let time = measure(&server, &mut replica);
            assert_eq!(time > SHORT, is_slow, "{line} with {value}: {time:?}");
        }
    }
}

#[test]
fn a_replica_keeps_what_it_started_with() {
    let server = start_server_with(&[&format!("--{NAME}"), "yes"], &[]);
    let mut replica = Replica::ask(&server, "PSYNC ? -1");
    let line = replica.read_line();
    replica.read_copy();
    let connection = &mut server.connect("");
    set(connection, "no");
    connection.expect_reply(OK);
    assert!(measure(&server, &mut replica) > SHORT);
    set(connection, "yes");
    connection.expect_reply(OK);
    drop(replica);
    let words: Vec<_> = line.split(' ').collect();
    let next = words[2].parse::<u64>().unwrap() + 1;
    let mut replica = Replica::ask(&server, &format!("PSYNC {} {next}", words[1]));
    assert!(replica.read_line().starts_with("+CONTINUE"));
    let time = measure(&server, &mut replica);
    assert!(time < SHORT, "{time:?}");
}

#[test]
fn shown_written_and_described() {
    with_file("yes", |connection, expect_file| {
        expect(connection, "yes");
        expect_file("yes");
        set(connection, "NO");
        connection.expect_reply(OK);
        expect(connection, "no");
        expect_file("no");
    });
    let server = start_server();
    let connection = &mut server.connect("");
    expect(connection, "no");
    refuse(connection, "1", "argument must be 'yes' or 'no'");
    expect_description(connection, "bool", &[], &[]);
    ends_at_once("x");
}
