use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);
const TOGETHER: usize = 8;

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn wait_until(what: &str, mut is_done: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !is_done() {
        assert!(Instant::now() < deadline, "waited in vain until {what}");
        sleep(PAUSE);
    }
}

fn read_directory(connection: &mut Connection) -> PathBuf {
    connection.send(&request(&[b"CONFIG", b"GET", b"dir"]));
    let lines = [(); 5].map(|()| receive_line(connection));
    PathBuf::from(&lines[4])
}

fn saved_file(connection: &mut Connection) -> PathBuf {
    let files = fs::read_dir(read_directory(connection)).unwrap();
    let mut files = files.map(|file| file.unwrap());
    let file = files.find(|file| file.file_name() != "log" && file.path().is_file());
    file.expect("SAVE has left no file").path()
}

fn start_with_keys() -> (OwnServer, PathBuf) {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "MSET first 1 second 2", OK);
    run(&mut connection, "SAVE", OK);
    let file = saved_file(&mut connection);
    server.kill();
    (server, file)
}

fn is_refused(server: &OwnServer) {
    let _ = catch_unwind(AssertUnwindSafe(|| server.start_again()));
    wait_until("the server has refused the file", || {
        server.ended().is_some()
    });
    let status = server.ended().unwrap();
    assert!(!status.success(), "the server ended without an error");
}

fn is_taken(server: &OwnServer) {
    server.start_again();
    let mut connection = server.connect("");
    wait_until("the server has read the file", || {
        connection.send(&request(&[b"DBSIZE"]));
        receive_line(&mut connection) == ":2"
    });
}

fn refuses_cut_files(first: usize) {
    let (server, file) = start_with_keys();
    let whole = fs::read(&file).unwrap();
    for length in (first..whole.len()).step_by(TOGETHER) {
        println!("{length} of {} bytes", whole.len());
        fs::write(&file, &whole[..length]).unwrap();
        is_refused(&server);
    }
    fs::write(&file, &whole).unwrap();
    is_taken(&server);
}

#[test]
fn a_file_cut_at_any_place_stops_the_start() {
    scope(|scope| {
        for first in 1..=TOGETHER {
            scope.spawn(move || refuses_cut_files(first));
        }
    });
}
