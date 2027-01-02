use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, OwnServer, array, free_port, launch_server, request, run, start_server,
    start_server_with,
};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const SHORT: Duration = Duration::from_millis(300);
const PAUSE: Duration = Duration::from_millis(10);
const KINDS: [(&str, &str); 2] = [
    ("TERM", "shutdown-on-sigterm"),
    ("INT", "shutdown-on-sigint"),
];
const POINTS: &str = "3600 1";
const WRONG: &str = "argument(s) must be one of the following: default, save, nosave, now, force";
const BOTH: &str = "shutdown options SAVE and NOSAVE can't be used simultaneously";

struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        let port = free_port().unwrap();
        let path = std::env::temp_dir().join(format!("hotkeep-signals-{port}"));
        fs::create_dir(&path).unwrap();
        Folder(path)
    }

    fn start(&self, points: &str, others: &[&str]) -> OwnServer {
        let own = ["--dir", self.0.to_str().unwrap(), "--save", points];
        start_server_with(&[&own, others].concat(), &[])
    }

    fn is_empty(&self) -> bool {
        fs::read_dir(&self.0).unwrap().next().is_none()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn read_bulk(connection: &mut Connection) -> String {
    let length = read_line(connection)[1..].parse::<usize>().unwrap();
    let text = connection.receive_exactly(length + 2);
    String::from_utf8(text).unwrap().trim_end().into()
}

fn send_signal(server: &OwnServer, kind: &str) {
    let connection = &mut server.connect("signal: ");
    connection.send(&request(&[b"INFO", b"server"]));
    let text = read_bulk(connection);
    let mut lines = text.lines();
    let id = lines.find_map(|line| line.strip_prefix("process_id:"));
    let script = format!("kill -{kind} \"$0\"");
    let sent = Command::new("sh")
        .args(["-c", &script, id.unwrap()])
        .status();
    assert!(sent.unwrap().success());
}

fn expect_end(server: &OwnServer, code: i32) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while server.ended().is_none() {
        assert!(Instant::now() < deadline, "the server does not end");
        sleep(PAUSE);
    }
    assert_eq!(server.ended().unwrap().code(), Some(code));
}

fn set(connection: &mut Connection, name: &str, value: &str) {
    connection.send(&request(&[
        b"CONFIG",
        b"SET",
        name.as_bytes(),
        value.as_bytes(),
    ]));
}

fn expect(connection: &mut Connection, name: &str, value: &str) {
    run(
        connection,
        &format!("CONFIG GET {name}"),
        &array(&[name, value]),
    );
}

fn expect_saved(points: &str, value: &str, is_saved: bool) {
    for (kind, name) in KINDS {
        for is_set_later in [false, true] {
            let folder = Folder::new();
            let first = [&*format!("--{name}"), value];
            let server = folder.start(points, &first[..if is_set_later { 0 } else { 2 }]);
            let connection = &mut server.connect("writer: ");
            run(connection, "SET key value", OK);
            if is_set_later {
                set(connection, name, value);
                connection.expect_reply(OK);
            }
            send_signal(&server, kind);
            expect_end(&server, 0);
            assert_eq!(!folder.is_empty(), is_saved, "{kind} {points} {value}");
        }
    }
}

fn start_pair(arguments: &[&str]) -> [OwnServer; 2] {
    let [primary, replica] = [start_server_with(arguments, &[]), start_server()];
    let [mut writer, mut reader] = [primary.connect("writer: "), replica.connect("reader: ")];
    let port = primary.port();
    run(&mut reader, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
    run(&mut writer, "SET key 0", OK);
    writer.send(&request(&[b"WAIT", b"1", b"0"]));
    writer.expect_reply_within(b":1\r\n", LONGEST_WAIT);
    replica.pause();
    run(&mut writer, "SET key 1", OK);
    [primary, replica]
}

#[test]
fn default_saves_as_the_points_say() {
    expect_saved(POINTS, "default", true);
    expect_saved("", "default", false);
}

#[test]
fn save_and_nosave_count_more_than_the_points() {
    expect_saved("", "save", true);
    expect_saved("", "now save", true);
    expect_saved(POINTS, "nosave", false);
    expect_saved(POINTS, "nosave now force", false);
}

#[test]
fn values_as_they_are_shown() {
    let server = start_server();
    let connection = &mut server.connect("");
    for (_, name) in KINDS {
        expect(connection, name, "default");
        for (value, shown) in [
            ("nosave", "nosave"),
            ("now force", "now force"),
            ("FORCE save now", "save now force"),
            ("default", "default"),
            ("default now", "now"),
            ("now default", "now"),
            ("save save", "save"),
            ("nosave force", "nosave force"),
        ] {
            set(connection, name, value);
            connection.expect_reply(OK);
            expect(connection, name, shown);
        }
        let start = format!("-ERR CONFIG SET failed (possibly related to argument '{name}') - ");
        for (value, reason) in [
            ("bad", WRONG),
            ("", WRONG),
            (" save", WRONG),
            ("save  now", WRONG),
            ("abort", WRONG),
            ("save bad nosave", WRONG),
            ("save nosave", BOTH),
        ] {
            set(connection, name, value);
            let reply = read_line(connection);
            assert!(reply.starts_with(&format!("{start}{reason}")), "{reply}");
            expect(connection, name, "nosave force");
        }
    }
    connection.send(&request(&[b"CONFIG", b"INFO", KINDS[0].1.as_bytes()]));
    assert_eq!(read_line(connection), "*1");
    assert_eq!(read_line(connection), "*8");
    let texts = [0; 5].map(|_| read_bulk(connection));
    assert_eq!(texts, ["name", KINDS[0].1, "type", "enum", "flags"]);
    assert_eq!(read_line(connection), "*1");
    assert_eq!(read_bulk(connection), "multi-arg");
}

#[test]
fn from_a_file_and_back_into_it() {
    let folder = Folder::new();
    let file = folder.0.join("main.conf");
    let text = "shutdown-on-sigterm nosave now\nshutdown-on-sigint \"save force\"\n";
    fs::write(&file, text).unwrap();
    let server = start_server_with(&[file.to_str().unwrap()], &[]);
    let connection = &mut server.connect("");
    expect(connection, "shutdown-on-sigterm", "nosave now");
    expect(connection, "shutdown-on-sigint", "save force");
    for (value, shown) in [("force now save", "save now force"), ("default", "default")] {
        set(connection, "shutdown-on-sigint", value);
        connection.expect_reply(OK);
        run(connection, "CONFIG REWRITE", OK);
        let text = fs::read_to_string(&file).unwrap();
        let start = format!("shutdown-on-sigterm nosave now\nshutdown-on-sigint {shown}\n");
        assert!(text.starts_with(&start), "{text}");
    }
}

#[test]
fn a_server_does_not_start_with_a_wrong_value() {
    for (_, name) in KINDS {
        let name = format!("--{name}");
        for words in [&["bad"][..], &[""], &["save", "nosave"], &["save nosave"]] {
            let arguments = [&[&*name], words].concat();
            let server = launch_server(free_port().unwrap(), &arguments, &[]);
            expect_end(&server, 1);
        }
        let server = start_server_with(&[&name, "force", "nosave"], &[]);
        expect(&mut server.connect(""), &name[2..], "nosave force");
    }
}

#[test]
fn force_ends_a_server_that_cannot_save() {
    for (kind, name) in KINDS {
        let folder = Folder::new();
        let server = folder.start("", &[&format!("--{name}"), "save"]);
        let connection = &mut server.connect("writer: ");
        run(connection, "SET key value", OK);
        fs::remove_dir_all(&folder.0).unwrap();
        send_signal(&server, kind);
        sleep(SHORT);
        assert!(server.ended().is_none());
        run(connection, "GET key", b"$5\r\nvalue\r\n");
        set(connection, name, "save force");
        connection.expect_reply(OK);
        send_signal(&server, kind);
        expect_end(&server, 0);
    }
}

#[test]
fn now_does_not_wait_for_a_replica() {
    for (kind, name) in KINDS {
        let [primary, replica] = start_pair(&[]);
        send_signal(&primary, kind);
        sleep(SHORT);
        assert!(primary.ended().is_none());
        drop((primary, replica));
        let [primary, _replica] = start_pair(&[&format!("--{name}"), "now"]);
        let start = Instant::now();
        send_signal(&primary, kind);
        expect_end(&primary, 0);
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}

#[test]
fn a_second_interrupt_ends_a_server_that_waits() {
    for first in ["INT", "TERM"] {
        let [primary, _replica] = start_pair(&[]);
        send_signal(&primary, first);
        sleep(SHORT);
        assert!(primary.ended().is_none());
        send_signal(&primary, "INT");
        expect_end(&primary, 1);
    }
}
