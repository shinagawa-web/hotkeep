use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

use support::{OwnServer, array, free_port, launch_server, request, run, start_server_with};

const REFUSED: &[u8] = b"-ERR CONFIG SET failed (possibly related to argument 'logfile') - \
    can't set immutable config\r\n";

struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        let port = free_port().unwrap();
        let path = std::env::temp_dir().join(format!("hotkeep-log-{port}"));
        fs::create_dir(&path).unwrap();
        Folder(path)
    }

    fn place(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().into()
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn wait_for_the_end(server: &OwnServer) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while server.ended().is_none() {
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(5));
    }
    assert!(!server.ended().unwrap().success());
}

#[test]
fn lines_go_to_the_file() {
    let folder = Folder::new();
    let path = folder.place("one.log");
    fs::write(&path, "first\n").unwrap();
    fs::create_dir(folder.place("users")).unwrap();
    let users = folder.place("users/all.acl");
    fs::write(&users, "").unwrap();
    let arguments = ["--logfile", &path, "--hz", "20", "--aclfile", &users];
    let server = start_server_with(&arguments, &[]);
    assert_eq!(server.log(), "");
    let text = folder.read("one.log");
    assert!(
        text.starts_with("first\n") && text.lines().count() > 1,
        "{text}"
    );
    let mut connection = server.connect("log: ");
    run(
        &mut connection,
        "CONFIG GET logfile",
        &array(&["logfile", &path]),
    );
    run(&mut connection, "CONFIG SET logfile x", REFUSED);
    let about = b"*1\r\n*6\r\n$4\r\nname\r\n$7\r\nlogfile\r\n$4\r\ntype\r\n$6\r\nstring\r\n\
        $5\r\nflags\r\n*1\r\n$9\r\nimmutable\r\n";
    run(&mut connection, "CONFIG INFO logfile", about);
    fs::rename(&path, folder.place("old.log")).unwrap();
    fs::remove_dir_all(folder.place("users")).unwrap();
    connection.send(&request(&[b"ACL", b"SAVE"]));
    connection.expect_reply(b"-ERR There was an error trying to save the ACLs. ");
    assert!(folder.read("one.log").contains("No such file or directory"));
    assert_eq!(server.log(), "");
}

#[test]
fn a_port_that_is_taken() {
    let folder = Folder::new();
    let path = folder.place("port.log");
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let server = launch_server(port, &["--logfile", &path], &[]);
    wait_for_the_end(&server);
    assert_eq!(server.log(), "");
    let text = folder.read("port.log");
    assert!(
        text.to_lowercase().contains("address already in use"),
        "{text}"
    );
}

#[test]
fn a_place_that_is_not_there() {
    let folder = Folder::new();
    let path = folder.place("none/one.log");
    let server = launch_server(free_port().unwrap(), &["--logfile", &path], &[]);
    wait_for_the_end(&server);
    let log = server.log();
    assert!(log.contains("No such file or directory"), "{log}");
}

#[test]
fn in_the_file_of_settings() {
    let folder = Folder::new();
    let file = folder.place("main.conf");
    let inside = folder.0.to_str().unwrap();
    let text = format!("hz 20\nlogfile inside.log\ndir {inside}\n");
    fs::write(&file, text).unwrap();
    let server = start_server_with(&[&file], &[]);
    assert_eq!(server.log(), "");
    assert!(!folder.read("inside.log").is_empty());
    drop(server);
    fs::write(&file, "logfile \"\"\nhz 20\n").unwrap();
    let server = start_server_with(&[&file], &[]);
    assert!(!server.log().is_empty());
    let mut connection = server.connect("empty: ");
    run(
        &mut connection,
        "CONFIG GET logfile",
        &array(&["logfile", ""]),
    );
    drop(server);
    let path = folder.place("other.log");
    let server = start_server_with(&[&file, "--logfile", &path], &[]);
    run(
        &mut server.connect("rewrite: "),
        "CONFIG REWRITE",
        b"+OK\r\n",
    );
    let wanted = format!("logfile \"{path}\"");
    let text = folder.read("main.conf");
    assert!(text.lines().any(|line| line == wanted), "{text}");
}
