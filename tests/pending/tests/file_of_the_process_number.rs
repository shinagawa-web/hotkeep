use std::fs;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

use support::{OwnServer, array, free_port, request, run, start_server_with};

const REFUSED: &[u8] = b"-ERR CONFIG SET failed (possibly related to argument 'pidfile') - \
    can't set immutable config\r\n";

struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        let port = free_port().unwrap();
        let path = std::env::temp_dir().join(format!("hotkeep-number-{port}"));
        fs::create_dir(&path).unwrap();
        Folder(path)
    }

    fn place(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().into()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn end(server: &OwnServer) {
    let mut connection = server.connect("end: ");
    connection.send(&request(&[b"SHUTDOWN", b"NOSAVE"]));
    let deadline = Instant::now() + Duration::from_secs(10);
    while server.ended().is_none() {
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_number_is_there_until_the_end() {
    let folder = Folder::new();
    let path = folder.place("one.pid");
    fs::write(&path, "an older and longer text\n").unwrap();
    let server = start_server_with(&["--pidfile", &path], &[]);
    let mut connection = server.connect("number: ");
    connection.send(&request(&[b"INFO", b"server"]));
    let mut text = String::new();
    while !text.contains("process_id:") || !text.ends_with("\r\n") {
        text.push(connection.receive_exactly(1)[0].into());
    }
    let number = text.trim_end().rsplit(':').next().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("{number}\n"));
    let mut connection = server.connect("setting: ");
    let shown = array(&["pidfile", &path]);
    run(&mut connection, "CONFIG GET pidfile", &shown);
    run(&mut connection, "CONFIG SET pidfile x", REFUSED);
    let about = b"*1\r\n*6\r\n$4\r\nname\r\n$7\r\npidfile\r\n$4\r\ntype\r\n$6\r\nstring\r\n\
        $5\r\nflags\r\n*1\r\n$9\r\nimmutable\r\n";
    run(&mut connection, "CONFIG INFO pidfile", about);
    end(&server);
    assert!(!fs::exists(&path).unwrap());
}

#[test]
fn a_place_that_is_not_there() {
    let folder = Folder::new();
    let path = folder.place("none/one.pid");
    let server = start_server_with(&["--pidfile", &path], &[]);
    let log = server.log();
    assert!(log.contains("No such file or directory"), "{log}");
    let shown = array(&["pidfile", &path]);
    run(&mut server.connect("none: "), "CONFIG GET pidfile", &shown);
    end(&server);
}

#[test]
fn in_the_file_of_settings() {
    let folder = Folder::new();
    let (file, path) = (folder.place("main.conf"), folder.place("two.pid"));
    fs::write(&file, "pidfile \"\"\n").unwrap();
    let server = start_server_with(&[&file], &[]);
    let mut connection = server.connect("empty: ");
    run(
        &mut connection,
        "CONFIG GET pidfile",
        &array(&["pidfile", ""]),
    );
    drop(server);
    let server = start_server_with(&[&file, "--pidfile", &path], &[]);
    assert!(fs::exists(&path).unwrap());
    let mut connection = server.connect("rewrite: ");
    run(&mut connection, "CONFIG REWRITE", b"+OK\r\n");
    let text = fs::read_to_string(&file).unwrap();
    let wanted = format!("pidfile \"{path}\"");
    assert!(text.lines().any(|line| line == wanted), "{text}");
}
