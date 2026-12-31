use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, set_many, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const KEYS: usize = 50_000;
const SIZE: usize = 100;
const PAIRS: usize = 100;
const STARTED: &[u8] = b"+Background saving started\r\n";

fn receive_line(connection: &mut Connection) -> String {
    let mut line = String::new();
    while !line.ends_with("\r\n") {
        line.push(connection.receive_exactly(1)[0].into());
    }
    line.trim_end().into()
}

fn receive_text(connection: &mut Connection) -> String {
    let length = receive_line(connection)[1..].parse::<usize>().unwrap();
    let text = connection.receive_exactly(length + 2);
    String::from_utf8(text).unwrap().trim_end().into()
}

fn is_saved(connection: &mut Connection) -> bool {
    connection.send(&request(&[b"INFO", b"persistence"]));
    let shown = receive_text(connection);
    let has_ended = shown.contains("rdb_bgsave_in_progress:0\r\n");
    assert!(!has_ended || shown.contains("rdb_last_bgsave_status:ok\r\n"));
    has_ended
}

fn save(server: &OwnServer) {
    let mut connection = server.connect("saving: ");
    run(&mut connection, "BGSAVE", STARTED);
    let deadline = Instant::now() + PATIENCE;
    while !is_saved(&mut connection) {
        assert!(Instant::now() < deadline, "the saving does not end");
        sleep(PAUSE);
    }
}

fn save_while_writing(server: &OwnServer, write: impl Fn(&mut Connection, usize) + Sync) {
    let has_ended = AtomicBool::new(false);
    let mut writer = server.connect("writer: ");
    write(&mut writer, 1);
    scope(|scope| {
        scope.spawn(|| {
            let mut round = 2;
            while !has_ended.load(Relaxed) {
                write(&mut writer, round);
                round += 1;
            }
        });
        save(server);
        has_ended.store(true, Relaxed);
    });
    server.kill();
    server.start_again();
}

fn start_with_keys() -> OwnServer {
    let server = start_server();
    set_many(&mut server.connect("filler: "), "key", 0..KEYS, SIZE);
    server
}

fn read(connection: &mut Connection, key: &str) -> usize {
    connection.send(&request(&[b"GET", key.as_bytes()]));
    receive_text(connection).parse().unwrap()
}

#[test]
fn a_file_has_all_or_nothing_of_one_command() {
    let server = start_with_keys();
    save_while_writing(&server, |writer, round| {
        for pair in 0..PAIRS {
            run(
                writer,
                &format!("MSET a:{pair} {round} b:{pair} {round}"),
                OK,
            );
        }
    });
    let mut reader = server.connect("reader: ");
    for pair in 0..PAIRS {
        let [first, second] = ["a", "b"].map(|name| read(&mut reader, &format!("{name}:{pair}")));
        assert_eq!(first, second, "pair {pair}");
    }
}

#[test]
fn a_renamed_key_is_in_the_file_once() {
    let server = start_with_keys();
    let mut filler = server.connect("filler: ");
    for pair in 0..PAIRS {
        run(&mut filler, &format!("SET 0:{pair} value"), OK);
    }
    save_while_writing(&server, |writer, round| {
        let (from, to) = ((round + 1) % 2, round % 2);
        for pair in 0..PAIRS {
            run(writer, &format!("RENAME {from}:{pair} {to}:{pair}"), OK);
        }
    });
    let mut reader = server.connect("reader: ");
    for pair in 0..PAIRS {
        run(&mut reader, &format!("EXISTS 0:{pair} 1:{pair}"), b":1\r\n");
    }
}

#[test]
fn a_file_has_no_write_without_the_writes_before_it() {
    let server = start_with_keys();
    save_while_writing(&server, |writer, round| {
        for number in 0..PAIRS {
            run(writer, &format!("SET count:{number} {round}"), OK);
        }
    });
    let mut reader = server.connect("reader: ");
    let rounds = (0..PAIRS).map(|number| read(&mut reader, &format!("count:{number}")));
    let rounds: Vec<_> = rounds.collect();
    assert!(
        rounds.is_sorted_by(|before, after| before >= after),
        "{rounds:?}"
    );
    assert!(rounds[0] - rounds[PAIRS - 1] <= 1, "{rounds:?}");
}
