use std::io::{Read, Write};
use std::net::TcpStream;
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};
use support::{OK, OwnServer, request, run, start_server};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(100);
const ROUNDS: usize = 8;
const TOGETHER: usize = 20;
const WRITERS: usize = 4;
const SCRIPT: &[u8] = b"local sum = 0
    for number = 1, 30000000 do sum = sum + number end
    return 'done'";
const HAS_ALL: &[u8] = b"local held = tonumber(redis.call('GET', KEYS[1]) or 0)
    return held >= tonumber(ARGV[1])";

fn wait_for_the_end(server: &OwnServer) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while server.ended().is_none() {
        assert!(Instant::now() < deadline, "it takes too long");
        sleep(PAUSE);
    }
}

fn end_beside_a_script() {
    let server = start_server();
    let [mut script, mut ending] = ["script: ", "ending: "].map(|name| server.connect(name));
    // On a busy machine the script may take longer than the usual limit for scripts.
    run(&mut ending, "CONFIG SET busy-reply-threshold 0", OK);
    script.send(&request(&[b"EVAL", SCRIPT, b"0"]));
    sleep(PAUSE);
    ending.send(&request(&[b"SHUTDOWN", b"NOSAVE"]));
    script.expect_reply_within(b"$4\r\ndone\r\n", LONGEST_WAIT);
    wait_for_the_end(&server);
}

fn count_answers(mut stream: TcpStream, key: &str) -> usize {
    let requests = request(&[b"INCR", key.as_bytes()]).repeat(TOGETHER);
    let mut replies = [0; 4096];
    let mut answered = 0;
    loop {
        let _ = stream.write_all(&requests);
        let length = stream.read(&mut replies).unwrap_or(0);
        if length == 0 {
            return answered;
        }
        let ends = replies[..length].iter().filter(|byte| **byte == b'\n');
        answered += ends.count();
    }
}

fn save_beside_writers() {
    let server = start_server();
    let mut ending = server.connect("ending: ");
    let writers = [(); WRITERS].map(|()| TcpStream::connect(("127.0.0.1", server.port())).unwrap());
    let mut number = 0;
    let writers = writers.map(|stream| {
        number += 1;
        let key = format!("key{number}");
        spawn(move || (count_answers(stream, &key), key))
    });
    sleep(PAUSE);
    ending.send(&request(&[b"SHUTDOWN", b"SAVE"]));
    let answered = writers.map(|writer| writer.join().unwrap());
    wait_for_the_end(&server);
    server.start_again();
    let mut connection = server.connect("started again: ");
    for (count, key) in answered {
        let count = count.to_string();
        let words = [b"EVAL", HAS_ALL, b"1", key.as_bytes(), count.as_bytes()];
        connection.send(&request(&words));
        connection.expect_reply(b":1\r\n");
    }
}

#[test]
fn the_reply_of_a_running_script_is_sent_before_the_end() {
    for _ in 0..ROUNDS {
        end_beside_a_script();
    }
}

#[test]
fn answered_writes_are_in_the_file_of_the_end() {
    for _ in 0..ROUNDS {
        save_beside_writers();
    }
}
