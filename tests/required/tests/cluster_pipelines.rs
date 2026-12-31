use support::{Connection, MISSING, OK, OwnServer, bulk, request, run, start_cluster};

const KEYS: usize = 40_000;
const AT_ONCE: usize = 1000;
const CROSSSLOT: &[u8] = b"-CROSSSLOT Keys in request don't hash to the same slot\r\n";

fn start() -> OwnServer {
    start_cluster(1).remove(0)
}

fn key(number: usize) -> String {
    format!("key:{number}")
}

fn value(number: usize) -> String {
    format!("value-{number}")
}

fn fill(connection: &mut Connection) {
    let numbers: Vec<_> = (0..KEYS).collect();
    for numbers in numbers.chunks(AT_ONCE) {
        let sets = numbers.iter().flat_map(|number| {
            request(&[b"SET", key(*number).as_bytes(), value(*number).as_bytes()])
        });
        connection.send(&sets.collect::<Vec<_>>());
        connection.expect_reply(&OK.repeat(numbers.len()));
    }
}

fn expect_values(connection: &mut Connection, numbers: &[usize]) {
    let names: Vec<_> = numbers.iter().map(|number| key(*number)).collect();
    let gets = names.iter().map(|name| request(&[b"GET", name.as_bytes()]));
    connection.send(&gets.collect::<Vec<_>>().concat());
    for number in numbers {
        connection.expect_reply(&bulk(value(*number).as_bytes()));
    }
}

#[test]
fn many_keys_are_read_and_changed_in_pipelines() {
    let server = start();
    let mut connection = server.connect("many: ");
    fill(&mut connection);
    let numbers: Vec<_> = (0..KEYS).step_by(7).collect();
    for numbers in numbers.chunks(AT_ONCE) {
        expect_values(&mut connection, numbers);
    }
    let deletes = (0..AT_ONCE).map(|number| request(&[b"DEL", key(number).as_bytes()]));
    connection.send(&deletes.collect::<Vec<_>>().concat());
    connection.expect_reply(&b":1\r\n".repeat(AT_ONCE));
    let gets = (0..AT_ONCE).map(|number| request(&[b"GET", key(number).as_bytes()]));
    connection.send(&gets.collect::<Vec<_>>().concat());
    connection.expect_reply(&MISSING.repeat(AT_ONCE));
    run(
        &mut connection,
        "DBSIZE",
        format!(":{}\r\n", KEYS - AT_ONCE).as_bytes(),
    );
}

#[test]
fn slots_are_checked_in_the_middle_of_a_pipeline() {
    let servers = start_cluster(2);
    let mut connection = servers[0].connect("slots: ");
    let moved = format!("-MOVED 12182 127.0.0.1:{}\r\n", servers[1].port());
    let requests: [(&[&[u8]], &[u8]); 8] = [
        (&[b"SET", b"bar", b"1"], OK),
        (&[b"SET", b"foo", b"1"], moved.as_bytes()),
        (&[b"INCR", b"bar"], b":2\r\n"),
        (&[b"EXISTS", b"bar", b"foo"], CROSSSLOT),
        (&[b"EXISTS", b"bar", b"bar"], b":2\r\n"),
        (&[b"GET", b"foo"], moved.as_bytes()),
        (&[b"GET", b"bar"], b"$1\r\n2\r\n"),
        (
            &[b"GET"],
            b"-ERR wrong number of arguments for 'get' command\r\n",
        ),
    ];
    let sent: Vec<_> = requests.iter().map(|(words, _)| request(words)).collect();
    connection.send(&sent.concat());
    for (_, reply) in requests {
        connection.expect_reply(reply);
    }
}
