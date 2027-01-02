use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    OK, OwnServer, array, bulk, free_port, launch_server, request, run, start_server_with,
};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const PONG: &str = "+PONG\r\n";
const IMMUTABLE: &str = "can't set immutable config";

struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        let port = free_port().unwrap();
        let path = std::env::temp_dir().join(format!("hotkeep-unix-{port}"));
        fs::create_dir(&path).unwrap();
        Folder(path)
    }

    fn socket(&self) -> String {
        self.0.join("socket").to_str().unwrap().into()
    }

    fn start(&self, others: &[&str]) -> OwnServer {
        let socket = self.socket();
        start_server_with(&[&["--unixsocket", &*socket], others].concat(), &[])
    }

    fn launch(&self, others: &[&str]) -> OwnServer {
        let socket = self.socket();
        let arguments = [&["--unixsocket", &*socket], others].concat();
        launch_server(free_port().unwrap(), &arguments, &[])
    }

    fn connect(&self) -> Client {
        let deadline = Instant::now() + LONGEST_WAIT;
        loop {
            if let Ok(stream) = UnixStream::connect(self.socket()) {
                stream.set_read_timeout(Some(LONGEST_WAIT)).unwrap();
                return Client(stream);
            }
            assert!(Instant::now() < deadline, "nobody listens");
            sleep(PAUSE);
        }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Client(UnixStream);

impl Client {
    fn read(&mut self, count: usize) -> String {
        let mut bytes = vec![0; count];
        self.0.read_exact(&mut bytes).unwrap();
        String::from_utf8(bytes).unwrap()
    }

    fn read_line(&mut self) -> String {
        let mut line = String::new();
        while !line.ends_with("\r\n") {
            line += &self.read(1);
        }
        line
    }

    fn send(&mut self, words: &[&str]) {
        let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
        self.0.write_all(&request(&words)).unwrap();
    }

    fn ask(&mut self, line: &str) -> String {
        self.send(&line.split(' ').collect::<Vec<_>>());
        let first = self.read_line();
        let Some(length) = first.strip_prefix('$') else {
            return first;
        };
        let length = length.trim_end().parse::<usize>().unwrap();
        self.read(length + 2).trim_end().into()
    }

    fn expect(&mut self, line: &str, reply: &[u8]) {
        self.send(&line.split(' ').collect::<Vec<_>>());
        let found = self.read(reply.len());
        assert_eq!(found.as_bytes(), reply, "{line}");
    }
}

fn expect_end(server: &OwnServer, code: i32) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while server.ended().is_none() {
        assert!(Instant::now() < deadline, "the server does not end");
        sleep(PAUSE);
    }
    assert_eq!(server.ended().unwrap().code(), Some(code));
}

fn field(line: &str, name: &str) -> String {
    let start = format!("{name}=");
    let mut fields = line.split(' ');
    let found = fields.find_map(|field| field.strip_prefix(&start));
    found.unwrap().into()
}

#[test]
fn beside_a_port() {
    let folder = Folder::new();
    let server = folder.start(&[]);
    let (mut client, mut other) = (folder.connect(), server.connect("port: "));
    assert_eq!(client.ask("PING"), PONG);
    run(&mut other, "SET key value", OK);
    client.expect("GET key", &bulk(b"value"));
    let long = "x".repeat(1 << 22);
    let mut writer = client.0.try_clone().unwrap();
    let words = request(&[b"SET", b"long", long.as_bytes()]);
    writer.write_all(&words).unwrap();
    client.expect("GET long", &[OK, &bulk(long.as_bytes())].concat());
    client.expect(
        "CONFIG GET unixsocket",
        &array(&["unixsocket", &*folder.socket()]),
    );
    client.expect(
        "CONFIG GET unixsocketperm",
        &array(&["unixsocketperm", "0"]),
    );
    client.expect(
        "CONFIG GET unixsocketgroup",
        &array(&["unixsocketgroup", ""]),
    );
    let id = client.ask("CLIENT ID");
    let killed = format!("CLIENT KILL ID {}", id[1..].trim_end());
    run(&mut other, &killed, b":1\r\n");
    assert_eq!(client.0.read(&mut [0]).unwrap(), 0);
}

#[test]
fn clients_as_they_are_shown() {
    let folder = Folder::new();
    let server = folder.start(&[]);
    let (mut client, mut second) = (folder.connect(), folder.connect());
    let shown = format!("[{}:0]:0", folder.socket());
    assert_eq!(second.ask("PING"), PONG);
    let line = client.ask("CLIENT INFO");
    assert_eq!(field(&line, "addr"), shown);
    assert_eq!(field(&line, "laddr"), shown);
    assert_eq!(field(&line, "flags"), "U");
    client.ask("CLIENT NO-EVICT on");
    client.ask("CLIENT TRACKING on BCAST");
    assert_eq!(field(&client.ask("CLIENT INFO"), "flags"), "tBUe");
    let mut other = server.connect("port: ");
    run(&mut other, "PING", PONG.as_bytes());
    for list in [
        "FLAGS U",
        &format!("ADDR {shown}"),
        &format!("LADDR {shown}"),
    ] {
        let found = client.ask(&format!("CLIENT LIST {list}"));
        assert_eq!(found.lines().count(), 2, "{list}: {found}");
    }
    let found = client.ask(&format!("CLIENT LIST NOT-ADDR {shown}"));
    assert_eq!(found.lines().count(), 1, "{found}");
    assert_eq!(client.ask("CLIENT LIST IP 127.0.0.1").lines().count(), 1);
    run(&mut other, &format!("CLIENT KILL ADDR {shown}"), b":2\r\n");
}

#[test]
fn monitor_and_the_slow_log() {
    let folder = Folder::new();
    let _server = folder.start(&["--slowlog-log-slower-than", "0"]);
    let (mut client, mut watcher) = (folder.connect(), folder.connect());
    watcher.expect("MONITOR", OK);
    client.expect("GET key", b"$-1\r\n");
    let line = watcher.read_line();
    let end = format!(" [0 unix:{}] \"GET\" \"key\"\r\n", folder.socket());
    assert!(line.ends_with(&end), "{line}");
    client.expect("EVAL return(1) 0", b":1\r\n");
    watcher.read_line();
    client.send(&["SLOWLOG", "GET", "1"]);
    let lines: Vec<_> = (0..14).map(|_| client.read_line()).collect();
    let shown = format!("[{}:0]:0\r\n", folder.socket());
    assert!(lines.contains(&shown), "{lines:?}");
}

#[test]
fn without_a_port() {
    let folder = Folder::new();
    let server = folder.launch(&["--port", "0"]);
    let mut client = folder.connect();
    client.expect("CONFIG GET port", &array(&["port", "0"]));
    assert!(client.ask("INFO server").contains("tcp_port:0\r\n"));
    client.expect("CONFIG SET bind 127.0.0.1", OK);
    client.expect("CONFIG GET port", &array(&["port", "0"]));
    client.expect(&format!("CONFIG SET port {}", server.port()), OK);
    let mut other = server.connect("port: ");
    run(&mut other, "PING", PONG.as_bytes());
    client.expect("CONFIG SET port 0", OK);
    assert!(server.connect_at("127.0.0.1").is_err());
    assert_eq!(client.ask("PING"), PONG);
}

#[test]
fn nowhere_to_listen() {
    let server = launch_server(free_port().unwrap(), &["--port", "0"], &[]);
    expect_end(&server, 1);
}

#[test]
fn the_rights_of_the_file() {
    for (rights, mode) in [("700", 0o700), ("777", 0o777), ("0770", 0o770), ("1", 1)] {
        let folder = Folder::new();
        let server = folder.start(&["--unixsocketperm", rights]);
        let found = fs::metadata(folder.socket()).unwrap();
        assert_eq!(found.permissions().mode() & 0o7777, mode);
        let mut other = server.connect("port: ");
        let shown = rights.trim_start_matches('0');
        let wanted = array(&["unixsocketperm", shown]);
        run(&mut other, "CONFIG GET unixsocketperm", &wanted);
    }
    for wrong in ["999", "1000", "abc", "-1"] {
        let folder = Folder::new();
        let server = folder.launch(&["--unixsocketperm", wrong]);
        expect_end(&server, 1);
    }
}

#[test]
fn the_group_of_the_file() {
    let folder = Folder::new();
    let own = fs::metadata(&folder.0).unwrap().gid();
    let groups = fs::read_to_string("/etc/group").unwrap();
    let mut groups = groups
        .lines()
        .map(|line| line.split(':').collect::<Vec<_>>());
    let own = own.to_string();
    let name = groups.find(|words| words[2] == own).unwrap()[0].to_string();
    let server = folder.start(&["--unixsocketgroup", &name]);
    let found = fs::metadata(folder.socket()).unwrap();
    assert_eq!(found.gid().to_string(), own);
    let mut other = server.connect("port: ");
    let wanted = array(&["unixsocketgroup", &name]);
    run(&mut other, "CONFIG GET unixsocketgroup", &wanted);
    for wrong in ["no-such-group", "1"] {
        let folder = Folder::new();
        expect_end(&folder.launch(&["--unixsocketgroup", wrong]), 1);
    }
}

#[test]
fn a_file_that_is_there_and_one_that_cannot_be() {
    let folder = Folder::new();
    fs::write(folder.socket(), "before").unwrap();
    let server = folder.start(&[]);
    assert_eq!(folder.connect().ask("PING"), PONG);
    server.start_again();
    let mut client = folder.connect();
    assert_eq!(client.ask("PING"), PONG);
    client.send(&["SHUTDOWN", "NOSAVE"]);
    expect_end(&server, 0);
    assert!(!fs::exists(folder.socket()).unwrap());
    let long = format!("{}/{}", folder.0.display(), "x".repeat(120));
    for path in [&long, "/no-such-folder/socket"] {
        let arguments = ["--unixsocket", path];
        expect_end(&launch_server(free_port().unwrap(), &arguments, &[]), 1);
    }
}

#[test]
fn they_do_not_change_later() {
    let folder = Folder::new();
    let file = folder.0.join("main.conf");
    let socket = folder.socket();
    fs::write(&file, format!("unixsocket {socket}\nunixsocketperm 750\n")).unwrap();
    let _server = start_server_with(&[file.to_str().unwrap()], &[]);
    let mut client = folder.connect();
    let kinds = [
        ("unixsocket", "/x"),
        ("unixsocketperm", "700"),
        ("unixsocketgroup", "x"),
    ];
    for (name, value) in kinds {
        let error = client.ask(&format!("CONFIG SET {name} {value}"));
        let start = "-ERR CONFIG SET failed (possibly related to argument";
        assert_eq!(error, format!("{start} '{name}') - {IMMUTABLE}\r\n"));
    }
    client.expect("CONFIG REWRITE", OK);
    let text = fs::read_to_string(&file).unwrap();
    let start = format!("unixsocket \"{socket}\"\nunixsocketperm 750\n");
    assert!(text.starts_with(&start), "{text}");
    assert!(!text.contains("unixsocketgroup"), "{text}");
    for (name, kind) in [("unixsocket", "string"), ("unixsocketgroup", "string")] {
        let texts = ["name", name, "type", kind, "flags"].map(|text| bulk(text.as_bytes()));
        let wanted = [b"*1\r\n*6\r\n", &*texts.concat(), &array(&["immutable"])].concat();
        client.expect(&format!("CONFIG INFO {name}"), &wanted);
    }
    let texts = ["name", "unixsocketperm", "type", "numeric", "flags"];
    let texts = texts.map(|text| bulk(text.as_bytes())).concat();
    let range = [bulk(b"range"), array(&["0", "511"])].concat();
    let flags = array(&["immutable"]);
    let wanted = [b"*1\r\n*8\r\n", &*texts, &flags, &range].concat();
    client.expect("CONFIG INFO unixsocketperm", &wanted);
}

#[test]
fn a_password_counts_there_too() {
    let folder = Folder::new();
    let _server = folder.start(&["--requirepass", "secret"]);
    let mut client = folder.connect();
    assert!(client.ask("PING").starts_with("-NOAUTH "));
    client.expect("AUTH secret", OK);
    assert_eq!(client.ask("PING"), PONG);
}
