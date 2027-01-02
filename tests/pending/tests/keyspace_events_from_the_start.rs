use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{OK, array, free_port, launch_server, run, start_server_with};

const ARGUMENT: &str = "--notify-keyspace-events";
const SETTING: &str = "notify-keyspace-events";
const PATIENCE: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);

#[test]
fn the_letters_are_a_start_argument() {
    for (given, shown) in [("KEA", "AKE"), ("x$E", "$xE"), ("KEAnm", "AnKEm"), ("", "")] {
        let server = start_server_with(&[ARGUMENT, given], &[]);
        let mut client = server.connect("client: ");
        let reply = array(&[SETTING, shown]);
        run(&mut client, &format!("CONFIG GET {SETTING}"), &reply);
    }
}

#[test]
fn events_are_told_from_the_start() {
    let server = start_server_with(&[ARGUMENT, "K$"], &[]);
    let [mut client, mut listener] = ["client: ", "listener: "].map(|name| server.connect(name));
    let channel = "__keyspace@0__:key";
    let reply = b"*3\r\n$9\r\nsubscribe\r\n$18\r\n__keyspace@0__:key\r\n:1\r\n";
    run(&mut listener, &format!("SUBSCRIBE {channel}"), reply);
    run(&mut client, "SET key value", OK);
    listener.expect_reply(&array(&["message", channel, "set"]));
}

#[test]
fn an_unknown_letter_ends_the_server() {
    let server = launch_server(free_port().unwrap(), &[ARGUMENT, "K?"], &[]);
    let deadline = Instant::now() + PATIENCE;
    let status = loop {
        if let Some(status) = server.ended() {
            break status;
        }
        assert!(Instant::now() < deadline, "the server still runs");
        sleep(PAUSE);
    };
    assert_eq!(status.code(), Some(1));
}
