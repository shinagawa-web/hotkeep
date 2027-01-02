use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, OwnServer, array, bulk, free_port, launch_server, request, run, start_server,
    start_server_with,
};

const NAME: &str = "locale-collate";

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

fn expect_description(connection: &mut Connection, kind: &str, flags: &[&str], range: &[&str]) {
    let count = 6 + range.len().min(2);
    let mut wanted = format!("*1\r\n*{count}\r\n").into_bytes();
    for text in ["name", NAME, "type", kind, "flags"] {
        wanted.extend(bulk(text.as_bytes()));
    }
    wanted.extend(array(flags));
    if !range.is_empty() {
        wanted.extend([bulk(b"range"), array(range)].concat());
    }
    run(connection, &format!("CONFIG INFO {NAME}"), &wanted);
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
        assert!(
            text.starts_with(&format!("{NAME} \"{wanted}\"\n")),
            "{text}"
        );
    });
    fs::remove_dir_all(&folder).unwrap();
}

const LETTERS: &str = "\
<code_set_name> UTF-8
<mb_cur_min> 1
<mb_cur_max> 1
<comment_char> %
<escape_char> /
CHARMAP
<A> /x41
<B> /x42
<C> /x43
<a> /x61
<b> /x62
<c> /x63
END CHARMAP
";
const ORDER: &str = "\
comment_char %
escape_char /
LC_COLLATE
order_start forward
<c>
<C>
<b>
<B>
<a>
<A>
order_end
END LC_COLLATE
";
const BY_BYTES: [&str; 8] = ["A", "Ab", "B", "C", "a", "ab", "b", "c"];
const TURNED: [&str; 8] = ["c", "C", "b", "B", "a", "ab", "A", "Ab"];
const INVALID: &str = "Invalid locale name";

/// A folder with the locale "turned", in which the letters go from c to A.
struct Locales(PathBuf);

impl Locales {
    fn new() -> Locales {
        let name = format!("hotkeep-locales-{}", free_port().unwrap());
        let folder = std::env::temp_dir().join(name);
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("letters"), LETTERS).unwrap();
        fs::write(folder.join("order"), ORDER).unwrap();
        let mut make = Command::new("localedef");
        make.current_dir(&folder);
        make.args(["-c", "-f", "./letters", "-i", "./order", "./turned"]);
        make.output().unwrap();
        assert!(folder.join("turned/LC_COLLATE").exists());
        Locales(folder)
    }

    fn start(&self, arguments: &[&str]) -> OwnServer {
        start_server_with(arguments, &[("LOCPATH", self.0.to_str().unwrap())])
    }
}

impl Drop for Locales {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fill(connection: &mut Connection) {
    run(connection, "RPUSH letters a A b B c C ab Ab", b":8\r\n");
}

#[test]
fn letters_are_sorted_by_the_locale() {
    let locales = Locales::new();
    let server = locales.start(&["--locale-collate", "turned"]);
    let connection = &mut server.connect("");
    expect(connection, "turned");
    fill(connection);
    run(connection, "SORT letters ALPHA", &array(&TURNED));
    run(connection, "SORT_RO letters ALPHA", &array(&TURNED));
    let mut backwards = TURNED;
    backwards.reverse();
    run(connection, "SORT letters ALPHA DESC", &array(&backwards));
    run(
        connection,
        "SORT letters ALPHA LIMIT 1 3",
        &array(&TURNED[1..4]),
    );
    run(connection, "SORT letters ALPHA STORE sorted", b":8\r\n");
    run(connection, "LRANGE sorted 0 -1", &array(&BY_BYTES));
}

#[test]
fn values_of_other_keys_are_sorted_by_the_locale() {
    let locales = Locales::new();
    let server = locales.start(&["--locale-collate", "turned"]);
    let connection = &mut server.connect("");
    run(connection, "RPUSH numbers 1 2 3 4", b":4\r\n");
    run(connection, "MSET word:1 A word:2 b word:4 c", OK);
    run(
        connection,
        "SORT numbers BY word:* ALPHA",
        &array(&["3", "4", "2", "1"]),
    );
    run(connection, "DEL numbers", b":1\r\n");
    run(connection, "RPUSH numbers 4 3 2 1", b":4\r\n");
    run(
        connection,
        "SORT numbers BY word:* ALPHA GET word:*",
        b"*4\r\n$-1\r\n$1\r\nc\r\n$1\r\nb\r\n$1\r\nA\r\n",
    );
}

#[test]
fn scripts_compare_by_the_locale() {
    let locales = Locales::new();
    let server = locales.start(&[]);
    let connection = &mut server.connect("");
    fill(connection);
    let compare = request(&[b"EVAL", b"return {'c' < 'a', 2}", b"0"]);
    connection.send(&compare);
    connection.expect_reply(b"*2\r\n$-1\r\n:2\r\n");
    set(connection, "turned");
    connection.expect_reply(OK);
    connection.send(&compare);
    connection.expect_reply(b"*2\r\n:1\r\n:2\r\n");
    connection.send(&request(&[
        b"EVAL",
        b"return redis.call('SORT', 'letters', 'ALPHA')",
        b"0",
    ]));
    connection.expect_reply(&array(&TURNED));
}

#[test]
fn it_can_change_while_the_server_runs() {
    let locales = Locales::new();
    let server = locales.start(&[]);
    let connection = &mut server.connect("");
    fill(connection);
    expect(connection, "");
    run(connection, "SORT letters ALPHA", &array(&BY_BYTES));
    for (value, letters) in [
        ("turned", TURNED),
        ("C", BY_BYTES),
        ("turned", TURNED),
        ("POSIX", BY_BYTES),
        ("turned", TURNED),
        ("C.UTF-8", BY_BYTES),
        ("turned", TURNED),
    ] {
        set(connection, value);
        connection.expect_reply(OK);
        expect(connection, value);
        run(connection, "SORT letters ALPHA", &array(&letters));
    }
    for value in ["nowhere", "no", "turned "] {
        refuse(connection, value, INVALID);
    }
    expect(connection, "turned");
    run(connection, "SORT letters ALPHA", &array(&TURNED));
    set(connection, "");
    connection.expect_reply(OK);
    expect(connection, "");
    run(connection, "SORT letters ALPHA", &array(&BY_BYTES));
    expect_description(connection, "string", &[], &[]);
}

#[test]
fn it_stays_when_another_setting_is_refused() {
    let locales = Locales::new();
    let server = locales.start(&[]);
    let connection = &mut server.connect("");
    fill(connection);
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    run(
        connection,
        &format!("CONFIG SET {NAME} turned port {port}"),
        b"-ERR CONFIG SET failed (possibly related to argument 'port') - Unable to listen on this \
          port. Check server logs.\r\n",
    );
    expect(connection, "");
    run(connection, "SORT letters ALPHA", &array(&BY_BYTES));
}

#[test]
fn a_file_keeps_it() {
    with_file("C", |connection, expect_file| {
        expect(connection, "C");
        set(connection, "POSIX");
        connection.expect_reply(OK);
        expect_file("POSIX");
    });
    ends_at_once("nowhere");
    expect(&mut start_server().connect(""), "");
}
