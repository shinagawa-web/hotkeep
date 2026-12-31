use std::io::{Read, Write};
use std::net::TcpStream;
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, set_many, start_server};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const KEYS: usize = 50_000;
const SIZE: usize = 1000;
const WRITERS: usize = 4;

fn wait_until(mut is_met: impl FnMut() -> bool) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while !is_met() {
        assert!(Instant::now() < deadline, "it takes too long");
        sleep(PAUSE);
    }
}

fn name(writer: usize) -> String {
    format!("count:{writer}")
}

fn increase(stream: &mut TcpStream, name: &str) -> Option<()> {
    let mut reply = [0; 64];
    let written = stream.write_all(&request(&[b"INCR", name.as_bytes()]));
    written.ok()?;
    let length = stream.read(&mut reply).ok()?;
    (length > 0).then(|| assert_eq!(reply[0], b':'))
}

fn count_answered(port: u16, writer: usize) -> usize {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_nodelay(true).unwrap();
    let name = name(writer);
    let mut count = 0;
    while increase(&mut stream, &name).is_some() {
        count += 1;
    }
    count
}

fn read_count(connection: &mut Connection, writer: usize) -> usize {
    connection.send(&request(&[b"INCR", name(writer).as_bytes()]));
    let mut reply = String::new();
    while !reply.ends_with("\r\n") {
        reply.push(connection.receive_exactly(1)[0].into());
    }
    reply[1..].trim_end().parse::<usize>().unwrap() - 1
}

fn end_while_writing(server: &OwnServer) {
    let mut ending = server.connect("ending: ");
    let port = server.port();
    let answered = scope(|scope| {
        let start = |writer| scope.spawn(move || count_answered(port, writer));
        let writers: [_; WRITERS] = std::array::from_fn(start);
        wait_until(|| (0..WRITERS).all(|writer| read_count(&mut ending, writer) > 0));
        ending.send(&request(&[b"SHUTDOWN", b"SAVE"]));
        writers.map(|writer| writer.join().unwrap())
    });
    wait_until(|| server.ended().is_some());
    server.start_again();
    let mut reader = server.connect("reader: ");
    for (writer, answered) in answered.into_iter().enumerate() {
        let kept = read_count(&mut reader, writer);
        assert!(kept >= answered, "{kept} of {answered} writes are kept");
    }
}

fn follow(replica: &OwnServer, primary: &OwnServer) {
    let port = primary.port().to_string();
    let mut follower = replica.connect("follower: ");
    follower.send(&request(&[b"REPLICAOF", b"127.0.0.1", port.as_bytes()]));
    follower.expect_reply(OK);
    let mut writer = primary.connect("writer: ");
    writer.send(&request(&[b"WAIT", b"1", b"0"]));
    writer.expect_reply_within(b":1\r\n", LONGEST_WAIT);
}

#[test]
fn a_server_that_saves_at_its_end_keeps_all_answered_writes() {
    let [server, replica] = [start_server(), start_server()];
    let mut connection = server.connect("filler: ");
    set_many(&mut connection, "key", 0..KEYS, SIZE);
    end_while_writing(&server);
    follow(&replica, &server);
    end_while_writing(&server);
}
