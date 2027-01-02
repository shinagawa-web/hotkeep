use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, OwnServer, array, bulk, free_port, launch_server, request, run, start_server,
    start_server_with,
};

const NAME: &str = "loglevel";
const LEVELS: [&str; 5] = ["debug", "verbose", "notice", "warning", "nothing"];
const UNKNOWN: &str = "argument(s) must be one of the following: debug, verbose, notice, \
    warning, nothing";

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

fn fails_to_save(connection: &mut Connection) {
    connection.send(b"ACL SAVE\r\n");
    let (reply, _) = connection.receive_for(Duration::from_millis(300));
    assert!(reply.starts_with(b"-ERR "), "{}", reply.escape_ascii());
}

fn grows(server: &OwnServer, connection: &mut Connection) -> bool {
    let before = server.log().len();
    fails_to_save(connection);
    server.log().len() > before
}

fn start_without_folder(level: &str) -> OwnServer {
    let name = format!("hotkeep-{NAME}-{}", free_port().unwrap());
    let folder = std::env::temp_dir().join(name);
    fs::create_dir(&folder).unwrap();
    let file = folder.join("users.acl");
    fs::write(&file, "user default on nopass ~* &* +@all\n").unwrap();
    let arguments = ["--aclfile", file.to_str().unwrap(), "--loglevel", level];
    let server = start_server_with(&arguments, &[]);
    fs::remove_dir_all(&folder).unwrap();
    server
}

#[test]
fn a_failure_is_written_unless_nothing_is() {
    let server = start_without_folder("nothing");
    let connection = &mut server.connect("");
    assert!(!grows(&server, connection), "{}", server.log());
    assert_eq!(server.log(), "");
    for level in ["warning", "NOTHING", "notice", "nothing", "debug"] {
        set(connection, level);
        connection.expect_reply(OK);
        let is_written = !level.eq_ignore_ascii_case("nothing");
        assert_eq!(grows(&server, connection), is_written, "{level}");
    }
}

#[test]
fn notes_at_the_start_need_a_low_level() {
    for (number, level) in LEVELS.into_iter().enumerate() {
        let server = start_server_with(&["--hz", "20", "--loglevel", level], &[]);
        let log = server.log();
        let is_noted = log.contains("monotonic clock") || log.contains("the setting hz");
        assert_eq!(is_noted, number < 3, "{level}: {log}");
    }
}

#[test]
fn shown_written_and_described() {
    with_file("warning", |connection, expect_file| {
        expect(connection, "warning");
        expect_file("warning");
        set(connection, "Verbose");
        connection.expect_reply(OK);
        expect(connection, "verbose");
        expect_file("verbose");
    });
    let server = start_server();
    let connection = &mut server.connect("");
    expect(connection, "notice");
    refuse(connection, "loud", UNKNOWN);
    let mut wanted = b"*1\r\n*8\r\n".to_vec();
    for text in ["name", NAME, "type", "enum", "flags"] {
        wanted.extend(bulk(text.as_bytes()));
    }
    wanted.extend(array(&[""; 0]));
    wanted.extend([bulk(b"values"), array(&LEVELS)].concat());
    run(connection, &format!("CONFIG INFO {NAME}"), &wanted);
    ends_at_once("loud");
}
