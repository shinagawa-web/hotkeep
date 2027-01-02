use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, OwnServer, array, free_port, launch_server, request, run, start_server,
    start_server_with,
};

const PAUSE: Duration = Duration::from_millis(10);
const PATIENCE: Duration = Duration::from_secs(10);
const FILES: [&str; 2] = ["dump.rdb", "hotkeep.data"];
const INVALID: &str = "-ERR CONFIG SET failed (possibly related to argument 'save') - \
    Invalid save parameters\r\n";

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap()
}

fn set_points(connection: &mut Connection, points: &str, wanted: &[u8]) {
    connection.send(&request(&[
        b"CONFIG".as_slice(),
        b"SET",
        b"save",
        points.as_bytes(),
    ]));
    connection.expect_reply(wanted);
}

fn expect_points(connection: &mut Connection, points: &str) {
    run(connection, "CONFIG GET save", &array(&["save", points]));
}

fn field(connection: &mut Connection, name: &str) -> String {
    connection.send(&request(&[b"INFO", b"persistence"]));
    let length = receive_line(connection)[1..].trim_end().parse::<usize>();
    let text = connection.receive_exactly(length.unwrap() + 2);
    let text = String::from_utf8(text).unwrap();
    let mut fields = text.lines().filter_map(|line| line.split_once(':'));
    let found = fields.find(|(field, _)| *field == name);
    found
        .unwrap_or_else(|| panic!("no {name} in {text}"))
        .1
        .into()
}

fn changes(connection: &mut Connection) -> String {
    field(connection, "rdb_changes_since_last_save")
}

fn last_save(connection: &mut Connection) -> u64 {
    connection.send(&request(&[b"LASTSAVE"]));
    receive_line(connection)[1..].trim_end().parse().unwrap()
}

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !ready() {
        assert!(Instant::now() < deadline, "waited in vain until {what}");
        sleep(PAUSE);
    }
}

fn wait_for_a_save(connection: &mut Connection) {
    wait_until("the changes are saved", || changes(connection) == "0");
    wait_until("the save has ended", || {
        field(connection, "rdb_bgsave_in_progress") == "0"
    });
}

fn find_directory(connection: &mut Connection) -> PathBuf {
    connection.send(&request(&[b"CONFIG", b"GET", b"dir"]));
    let lines = [(); 5].map(|()| receive_line(connection));
    lines[4].trim_end().into()
}

fn has_saved(directory: &Path) -> bool {
    FILES.iter().any(|file| directory.join(file).is_file())
}

fn wait_for_end(server: &OwnServer) {
    wait_until("the server has ended", || server.ended().is_some());
    assert!(server.ended().unwrap().success());
}

fn saves_at_the_end(points: &str, words: &[&[u8]]) -> bool {
    let server = start_server_with(&["--save", points], &[]);
    let mut connection = server.connect("ending: ");
    let directory = find_directory(&mut connection);
    run(&mut connection, "SET key value", OK);
    connection.send(&request(words));
    wait_for_end(&server);
    has_saved(&directory)
}

#[test]
fn points_are_set_and_shown() {
    let server = start_server();
    let mut connection = server.connect("points: ");
    expect_points(&mut connection, "");
    for (points, shown) in [
        ("3600 1 300 100", "3600 1 300 100"),
        ("60 10000", "60 10000"),
        ("3600 1 7200 1 3600 1", "3600 1 7200 1 3600 1"),
        ("3600 2147483647", "3600 2147483647"),
        ("99999999999 1", "99999999999 1"),
        ("03600 +1", "3600 1"),
        ("", ""),
        ("3600 5", "3600 5"),
    ] {
        set_points(&mut connection, points, OK);
        expect_points(&mut connection, shown);
    }
    for points in [
        "60",
        "60 1 300",
        "60 1 x 2",
        "60 x",
        "0 1",
        "-1 1",
        "60 -1",
        "1.5 1",
        " 60 1",
        "60 1 ",
        "60  1",
        "60\t1",
        "\"\"",
        "no",
        "60 \u{e9}",
    ] {
        set_points(&mut connection, points, INVALID.as_bytes());
        expect_points(&mut connection, "3600 5");
    }
    connection.send(&request(&[b"CONFIG", b"SET", b"save", b"\xff 1"]));
    connection.expect_reply(INVALID.as_bytes());
    run(
        &mut connection,
        "CONFIG SET save 60 1",
        b"-ERR syntax error\r\n",
    );
    let error = INVALID.replace("Invalid save parameters", "duplicate parameter");
    run(
        &mut connection,
        "CONFIG SET save 60 save 50",
        error.as_bytes(),
    );
    let words: [&[u8]; 6] = [b"CONFIG", b"SET", b"maxmemory", b"100mb", b"SAVE", b"60"];
    connection.send(&request(&words));
    assert!(receive_line(&mut connection).ends_with("Invalid save parameters\r\n"));
    run(
        &mut connection,
        "CONFIG GET maxmemory",
        &array(&["maxmemory", "0"]),
    );
    expect_points(&mut connection, "3600 5");
}

#[test]
fn arguments_add_points() {
    for (arguments, shown) in [
        (&["--save", "3600 1"][..], "3600 1"),
        (&["--save", "3600 1", "--save", "300 100"], "3600 1 300 100"),
        (&["--save", "3600 1 300 100"], "3600 1 300 100"),
        (&["--SAVE", "3600", "1", "300", "100"], "3600 1 300 100"),
        (&["--save", "3600 1", "--save", ""], ""),
        (&["--save", "3600 1", "--save"], ""),
        (
            &["--save", "3600 1", "--save", "", "--save", "60 2"],
            "60 2",
        ),
    ] {
        let server = start_server_with(arguments, &[]);
        expect_points(&mut server.connect("arguments: "), shown);
    }
}

#[test]
fn wrong_arguments_end_the_server() {
    for arguments in [
        &["--save", "x"][..],
        &["--save", "60"],
        &["--save", "0 1"],
        &["--save", "60 1", "300 2"],
        &["--save", "", ""],
    ] {
        let server = launch_server(free_port().unwrap(), arguments, &[]);
        wait_until("the server has ended", || server.ended().is_some());
        assert!(!server.ended().unwrap().success(), "{arguments:?}");
    }
}

#[test]
fn a_rewritten_file_has_the_points_in_one_line() {
    let port = free_port().unwrap();
    let file = std::env::temp_dir().join(format!("hotkeep-save-points-{port}.conf"));
    fs::write(&file, "save 10 1\n# between\nsave 20 2\nmaxclients 400\n").unwrap();
    let server = start_server_with(&[file.to_str().unwrap(), "--save", ""], &[]);
    let mut connection = server.connect("file: ");
    expect_points(&mut connection, "");
    for (points, line) in [
        ("3600 1 300 100", "save 3600 1 300 100"),
        ("", "save \"\""),
        ("60 5", "save 60 5"),
    ] {
        set_points(&mut connection, points, OK);
        run(&mut connection, "CONFIG REWRITE", OK);
        let text = fs::read_to_string(&file).unwrap();
        let lines: Vec<_> = text.lines().filter(|line| !line.is_empty()).collect();
        assert_eq!(lines[..3], [line, "# between", "maxclients 400"], "{text}");
        let count = lines.iter().filter(|line| line.starts_with("save")).count();
        assert_eq!(count, 1, "{text}");
    }
    fs::write(&file, "maxclients 400\n").unwrap();
    run(&mut connection, "CONFIG REWRITE", OK);
    let text = fs::read_to_string(&file).unwrap();
    fs::remove_file(&file).unwrap();
    assert!(text.lines().any(|line| line == "save 60 5"), "{text}");
}

#[test]
fn enough_changes_are_saved_after_the_time() {
    let server = start_server_with(&["--save", "3600 1", "--save", "1 3"], &[]);
    let mut connection = server.connect("saved: ");
    let directory = find_directory(&mut connection);
    let first = last_save(&mut connection);
    run(&mut connection, "SET a 1", OK);
    run(&mut connection, "SET b 2", OK);
    sleep(Duration::from_millis(2500));
    assert_eq!(changes(&mut connection), "2");
    assert_eq!(last_save(&mut connection), first);
    assert!(!has_saved(&directory));
    run(&mut connection, "SET c 3", OK);
    wait_for_a_save(&mut connection);
    let second = last_save(&mut connection);
    assert!(second > first + 1, "{first} {second}");
    assert_eq!(field(&mut connection, "rdb_last_bgsave_status"), "ok");
    run(&mut connection, "MSET d 4 e 5 f 6", OK);
    wait_for_a_save(&mut connection);
    let third = last_save(&mut connection);
    assert!(third > second + 1, "{second} {third}");
    server.start_again();
    let mut connection = server.connect("started again: ");
    wait_until("the keys are loaded", || {
        field(&mut connection, "loading") == "0"
    });
    run(&mut connection, "DBSIZE", b":6\r\n");
}

#[test]
fn points_work_from_the_moment_they_are_set() {
    let server = start_server();
    let mut connection = server.connect("later: ");
    let directory = find_directory(&mut connection);
    run(&mut connection, "SET a 1", OK);
    sleep(Duration::from_millis(2500));
    assert!(!has_saved(&directory));
    set_points(&mut connection, "1 1", OK);
    wait_for_a_save(&mut connection);
    assert!(has_saved(&directory));
    set_points(&mut connection, "", OK);
    run(&mut connection, "SET a 2", OK);
    sleep(Duration::from_millis(2500));
    assert_eq!(changes(&mut connection), "1");
}

#[test]
fn a_failed_save_is_tried_again_after_some_seconds() {
    let server = start_server();
    let mut connection = server.connect("failed: ");
    let directory = find_directory(&mut connection);
    for file in FILES {
        fs::create_dir(directory.join(file)).unwrap();
    }
    let first = last_save(&mut connection);
    run(&mut connection, "SET a 1", OK);
    set_points(&mut connection, "1 1", OK);
    wait_until("a save has failed", || {
        field(&mut connection, "rdb_last_bgsave_status") == "err"
    });
    let failed = Instant::now();
    assert_eq!(changes(&mut connection), "1");
    assert_eq!(last_save(&mut connection), first);
    connection.send(&request(&[b"SHUTDOWN"]));
    assert!(receive_line(&mut connection).starts_with("-ERR "));
    for file in FILES {
        fs::remove_dir(directory.join(file)).unwrap();
    }
    wait_for_a_save(&mut connection);
    let waited = failed.elapsed();
    assert!(waited > Duration::from_secs(4), "{waited:?}");
    assert_eq!(field(&mut connection, "rdb_last_bgsave_status"), "ok");
    assert!(last_save(&mut connection) > first);
    run(&mut connection, "SET a 2", OK);
}

#[test]
fn a_shutdown_saves_when_there_are_points() {
    assert!(saves_at_the_end("3600 100", &[b"SHUTDOWN"]));
    assert!(saves_at_the_end("3600 100", &[b"SHUTDOWN", b"NOW"]));
    assert!(saves_at_the_end("", &[b"SHUTDOWN", b"SAVE"]));
    assert!(!saves_at_the_end("3600 100", &[b"SHUTDOWN", b"NOSAVE"]));
    assert!(!saves_at_the_end("", &[b"SHUTDOWN"]));
}

#[test]
fn a_signal_saves_when_there_are_points() {
    for (points, is_saved) in [("3600 100", true), ("", false)] {
        let server = start_server_with(&["--save", points], &[]);
        let mut connection = server.connect("signal: ");
        let directory = find_directory(&mut connection);
        run(&mut connection, "SET key value", OK);
        connection.send(&request(&[b"INFO", b"server"]));
        let length = receive_line(&mut connection)[1..]
            .trim_end()
            .parse::<usize>();
        let text = connection.receive_exactly(length.unwrap() + 2);
        let text = String::from_utf8(text).unwrap();
        let mut lines = text.lines();
        let id = lines.find_map(|line| line.strip_prefix("process_id:"));
        let sent = Command::new("sh")
            .args(["-c", "kill -TERM \"$0\"", id.unwrap()])
            .status();
        assert!(sent.unwrap().success());
        wait_for_end(&server);
        assert_eq!(has_saved(&directory), is_saved);
    }
}
