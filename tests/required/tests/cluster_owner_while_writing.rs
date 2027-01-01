use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::thread::sleep;
use std::time::{Duration, Instant};
use std::{env, fs};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(15);
const PAUSE: Duration = Duration::from_millis(5);

struct Directory(PathBuf);

impl Directory {
    fn create() -> Directory {
        let name = format!("hotkeep-tests-owner-while-writing-{}", process::id());
        let path = env::temp_dir().join(name);
        fs::create_dir(&path).unwrap();
        Directory(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Member {
    server: OwnServer,
    connection: Connection,
    bus_port: u16,
}

fn receive(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let line = String::from_utf8(line).unwrap();
    let line = line.trim_end();
    let Some(length) = line.strip_prefix('$') else {
        return line.into();
    };
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap().trim_end().into()
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    receive(connection)
}

impl Member {
    fn start(file: &Path) -> Member {
        let bus_port = free_port().unwrap();
        let port = bus_port.to_string();
        let mut arguments = vec!["--cluster-enabled", "yes", "--cluster-port", &port];
        arguments.extend(["--cluster-config-file", file.to_str().unwrap()]);
        arguments.extend(["--cluster-node-timeout", "8000"]);
        arguments.extend(["--cluster-require-full-coverage", "no"]);
        let server = start_server_with(&arguments, &[]);
        let connection = server.connect("member: ");
        Member {
            server,
            connection,
            bus_port,
        }
    }

    fn check(&mut self, line: &str, reply: &str) {
        assert_eq!(ask(&mut self.connection, line), reply, "{line}");
    }

    fn wait_for(&mut self, line: &str, part: &str) {
        let deadline = Instant::now() + LONGEST_WAIT;
        while !ask(&mut self.connection, line).contains(part) {
            assert!(Instant::now() < deadline, "{line} never shows {part}");
            sleep(PAUSE);
        }
    }

    fn wait_for_members(&mut self, count: usize) {
        let deadline = Instant::now() + LONGEST_WAIT;
        let mut nodes = String::new();
        while nodes.matches('@').count() != count || nodes.contains("handshake") {
            assert!(Instant::now() < deadline, "{nodes}");
            nodes = ask(&mut self.connection, "CLUSTER NODES");
            sleep(PAUSE);
        }
    }

    fn finish_writing(&mut self) {
        self.check("CLUSTER SETSLOT 1 STABLE", "+OK");
    }
}

fn block_writing(file: &Path) {
    let new = format!("{}.new", file.display());
    let status = Command::new("mkfifo").arg(new).status().unwrap();
    assert!(status.success());
}

#[test]
fn a_new_owner_is_named_while_the_file_of_the_cluster_is_written() {
    let directory = Directory::create();
    let files = ["owner.conf", "other.conf"].map(|name| directory.0.join(name));
    let mut members = files.each_ref().map(|file| Member::start(file));
    let [owner, other] = &mut members;
    owner.check("CLUSTER SET-CONFIG-EPOCH 1", "+OK");
    other.check("CLUSTER SET-CONFIG-EPOCH 2", "+OK");
    let (port, bus_port) = (other.server.port(), other.bus_port);
    owner.check(&format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}"), "+OK");
    for member in [&mut *owner, &mut *other] {
        member.wait_for_members(2);
    }
    other.finish_writing();
    block_writing(&files[1]);
    owner.check("CLUSTER ADDSLOTSRANGE 0 16383", "+OK");
    other.wait_for("CLUSTER NODES", " 0-16383");
    other.wait_for("CLUSTER INFO", "cluster_state:ok");
    let moved = format!("-MOVED 12182 127.0.0.1:{}", owner.server.port());
    other.check("GET foo", &moved);
}
