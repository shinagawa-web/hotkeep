use support::{Connection, OK, exchange, request, run, start_server};

const GET: &[&[u8]] = &[b"GET", b"key"];
const RESET: &[&[u8]] = &[b"CONFIG", b"RESETSTAT"];
const TIMES: &[&[u8]] = &[b"LATENCY", b"HISTOGRAM", b"get"];
const MULTI: &[&[u8]] = &[b"MULTI"];
const EXEC: &[&[u8]] = &[b"EXEC"];
const NONE: &[u8] = b"$-1\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";

fn join(requests: &[&[&[u8]]]) -> Vec<u8> {
    let requests = requests.iter().map(|words| request(words));
    requests.collect::<Vec<_>>().concat()
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = String::new();
    while !line.ends_with("\r\n") {
        line.push(connection.receive_exactly(1)[0].into());
    }
    line.trim_end().into()
}

fn expect_times(connection: &mut Connection, calls: usize) {
    let lines = [(); 10].map(|()| read_line(connection));
    let start = ["*2", "$3", "get", "*4", "$5", "calls"];
    assert_eq!(lines[..6], start);
    assert_eq!(lines[6], format!(":{calls}"));
    let size = lines[9][1..].parse::<usize>().unwrap();
    (0..size).for_each(|_| drop(read_line(connection)));
}

fn on_new_counts(test: impl FnOnce(&mut Connection)) {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "CONFIG RESETSTAT", OK);
    test(connection);
}

#[test]
fn a_reset_forgets_the_times_of_commands_before_it() {
    on_new_counts(|connection| {
        let requests = join(&[GET, GET, RESET, GET]);
        exchange(connection, &requests, &[NONE, NONE, OK, NONE].concat());
        connection.send(&request(TIMES));
        expect_times(connection, 1);
    });
}

#[test]
fn a_reset_in_a_transaction_forgets_the_times_of_commands_before_it() {
    on_new_counts(|connection| {
        let requests = join(&[MULTI, GET, RESET, GET, EXEC]);
        let queued = [OK, QUEUED, QUEUED, QUEUED].concat();
        let replies = [&queued, b"*3\r\n".as_slice(), NONE, OK, NONE].concat();
        exchange(connection, &requests, &replies);
        connection.send(&request(TIMES));
        expect_times(connection, 1);
    });
}

#[test]
fn times_hold_the_commands_sent_before_in_one_pipeline() {
    on_new_counts(|connection| {
        connection.send(&join(&[GET, GET, TIMES]));
        connection.expect_reply(&NONE.repeat(2));
        expect_times(connection, 2);
    });
}

#[test]
fn times_hold_the_commands_before_in_a_transaction() {
    on_new_counts(|connection| {
        connection.send(&join(&[MULTI, GET, TIMES, EXEC]));
        connection.expect_reply(&[OK, QUEUED, QUEUED, b"*2\r\n", NONE].concat());
        expect_times(connection, 1);
    });
}
