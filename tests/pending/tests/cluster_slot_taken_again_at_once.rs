use std::thread::sleep;
use std::time::{Duration, Instant};

use support::{Connection, OK, request, run, start_cluster};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const ROUNDS: usize = 4;
const KEYS: usize = 200_000;
const KEYS_TOGETHER: usize = 1000;
const MESSAGES: usize = 20;

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn read_bytes(connection: &mut Connection) -> Vec<u8> {
    let head = read_line(connection);
    let length: usize = head.strip_prefix('$').unwrap().parse().unwrap();
    let mut bytes = connection.receive_exactly(length + 2);
    bytes.truncate(length);
    bytes
}

fn ask_for_bytes(connection: &mut Connection, words: &[&[u8]]) -> Vec<u8> {
    connection.send(&request(words));
    read_bytes(connection)
}

fn write_step(step: &str, name: &str, source: &[u8]) -> Vec<u8> {
    let start = [b"CLUSTER", b"SYNCSLOTS".as_slice(), step.as_bytes()];
    request(&[&start[..], &[name.as_bytes(), source, b"5061", b"5061"]].concat())
}

fn fill(connection: &mut Connection) {
    for first in (1..KEYS).step_by(KEYS_TOGETHER) {
        let keys = first..first + KEYS_TOGETHER;
        let words: Vec<_> = keys.map(|number| format!("{{bar}}{number}")).collect();
        let pairs = words.iter().flat_map(|key| [key.as_bytes(), b"old"]);
        let words: Vec<_> = [&b"MSET"[..]].into_iter().chain(pairs).collect();
        connection.send(&request(&words));
        connection.expect_reply(OK);
    }
}

fn wait_until_moved(connection: &mut Connection) {
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        connection.send(&request(&[b"EXISTS", b"{bar}0"]));
        if read_line(connection).starts_with("-MOVED") {
            return;
        }
        assert!(Instant::now() < deadline, "the slot does not move");
        sleep(Duration::from_micros(200));
    }
}

/// The server hears from the other one that its slot was taken and takes it back at once, while
/// it still has to remove many old keys. Messages of the other one come in the meantime.
#[test]
fn a_slot_that_is_taken_back_at_once_keeps_its_new_keys() {
    let servers = start_cluster(2);
    let mut first = servers[0].connect("first: ");
    let mut second = servers[1].connect("second: ");
    first.send(&request(&[b"INFO", b"server"]));
    let info = String::from_utf8(read_bytes(&mut first)).unwrap();
    if info.contains("server_name:valkey") {
        return;
    }
    let [first_id, second_id] =
        [&mut first, &mut second].map(|one| ask_for_bytes(one, &[b"CLUSTER", b"MYID"]));
    run(&mut first, "SET {bar}0 new", OK);
    let dumped = ask_for_bytes(&mut first, &[b"DUMP", b"{bar}0"]);
    for round in 0..ROUNDS {
        fill(&mut first);
        let name = format!("there-{round}");
        for step in ["HOTKEEP.START", "HOTKEEP.TAKE"] {
            second.send(&write_step(step, &name, &first_id));
            second.expect_reply(OK);
        }
        wait_until_moved(&mut first);
        let name = format!("back-{round}");
        let start = [&b"CLUSTER"[..], b"SYNCSLOTS", b"HOTKEEP.KEY"];
        let key = [name.as_bytes(), b"{bar}0", b"0", &dumped];
        let steps = [
            write_step("HOTKEEP.START", &name, &second_id),
            request(&[start.as_slice(), &key].concat()),
            write_step("HOTKEEP.TAKE", &name, &second_id),
        ];
        first.send(&steps.concat());
        second.send(&request(&[b"CLUSTER", b"SETSLOT", b"5061", b"STABLE"]).repeat(MESSAGES));
        second.expect_reply(&OK.repeat(MESSAGES));
        first.expect_reply(&OK.repeat(steps.len()));
        run(&mut first, "GET {bar}0", b"$3\r\nnew\r\n");
        run(&mut first, "CLUSTER COUNTKEYSINSLOT 5061", b":1\r\n");
        wait_until_moved(&mut second);
    }
}
