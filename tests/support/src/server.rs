use crate::{Connection, OK, commands, connection, request};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{panicking, sleep};
use std::time::{Duration, Instant};
use std::{env, process};

pub const TIMEOUT: Duration = Duration::from_secs(5);

const LOG_LIMIT: usize = 4096;
pub const PING: &[u8] = b"*1\r\n$4\r\nPING\r\n";
pub const PONG: &[u8] = b"+PONG\r\n";
const STOP: i32 = 19;
const CONTINUE: i32 = 18;
const ONE_PROCESS: i32 = 1;
const UNTIL_STOPPED: i32 = 2;
const TERMINATE: u32 = 15;
const PORT_TAKEN: &str = "Address already in use";
const FIRST_PORT: u16 = 12_000;
const LAST_PORT: u16 = 32_000;
const REPOSITORY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

static OPEN_FILES: OnceLock<usize> = OnceLock::new();
static MAX_MEMORY: OnceLock<&str> = OnceLock::new();
static PASSWORD: OnceLock<&str> = OnceLock::new();
static STARTED: AtomicUsize = AtomicUsize::new(0);
static SERVER: OnceLock<Result<Arc<Server>, String>> = OnceLock::new();
static CLUSTER_SERVERS: Mutex<Vec<Arc<Server>>> = Mutex::new(Vec::new());

unsafe extern "C" {
    fn atexit(callback: extern "C" fn()) -> i32;
    fn _exit(status: i32) -> !;
    fn kill(id: i32, signal: i32) -> i32;
    fn waitid(kind: i32, id: u32, information: *mut u8, options: i32) -> i32;
}

pub struct Server {
    child: Mutex<Child>,
    port: u16,
    dir: PathBuf,
}

pub struct OwnServer {
    server: Arc<Server>,
    arguments: Vec<String>,
    variables: Vec<(String, String)>,
}

#[derive(Debug)]
pub enum Start {
    Answers,
    Ends(ExitStatus),
}

pub fn shared() -> &'static Arc<Server> {
    match SERVER.get_or_init(|| start().map(Arc::new)) {
        Ok(server) => server,
        Err(error) => panic!("{error}"),
    }
}

pub fn limit_open_files(limit: usize) {
    OPEN_FILES.set(limit).unwrap();
    assert!(SERVER.get().is_none(), "the server runs already");
}

pub fn limit_memory(limit: &'static str) {
    MAX_MEMORY.set(limit).unwrap();
    assert!(SERVER.get().is_none(), "the server runs already");
}

pub fn require_password(password: &'static str) {
    let given = PASSWORD.get_or_init(|| {
        assert!(SERVER.get().is_none(), "the server runs already");
        password
    });
    assert_eq!(*given, password);
}

pub fn start_with_memory_limit(limit: &str) -> Start {
    let server = launch(Some(limit)).unwrap();
    let deadline = Instant::now() + TIMEOUT;
    let start = loop {
        if let Some(status) = server.child.lock().unwrap().try_wait().unwrap() {
            break Some(Start::Ends(status));
        }
        if server.check().is_ok() {
            sleep(Duration::from_millis(100));
            let status = server.child.lock().unwrap().try_wait().unwrap();
            break Some(status.map_or(Start::Answers, Start::Ends));
        }
        if Instant::now() > deadline {
            break None;
        }
        sleep(Duration::from_millis(10));
    };
    server.stop();
    start.unwrap_or_else(|| panic!("with the limit {limit:?} the server neither answers nor ends"))
}

pub fn cpu_time() -> Duration {
    let id = shared().child.lock().unwrap().id();
    let stat = fs::read_to_string(format!("/proc/{id}/stat")).unwrap();
    let (_, fields) = stat.rsplit_once(')').unwrap();
    let ticks = fields.split_whitespace().skip(11).take(2);
    let ticks: u64 = ticks.map(|field| field.parse::<u64>().unwrap()).sum();
    Duration::from_millis(ticks * 10)
}

pub fn server_memory() -> usize {
    memory("VmRSS:")
}

pub fn server_reserved_memory() -> usize {
    memory("VmData:")
}

fn memory(kind: &str) -> usize {
    let id = shared().child.lock().unwrap().id();
    let status = fs::read_to_string(format!("/proc/{id}/status")).unwrap();
    let mut words = status.split_whitespace();
    words.find(|word| *word == kind).unwrap();
    words.next().unwrap().parse::<usize>().unwrap() * 1024
}

pub fn start_server() -> OwnServer {
    start_server_with(&[], &[])
}

pub fn start_server_with(arguments: &[&str], variables: &[(&str, &str)]) -> OwnServer {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let own = launch_server(free_port().unwrap(), arguments, variables);
        if own.comes_up(0, deadline) {
            return own;
        }
    }
}

pub fn launch_server(port: u16, arguments: &[&str], variables: &[(&str, &str)]) -> OwnServer {
    let arguments: Vec<_> = arguments.iter().map(|text| text.to_string()).collect();
    let variables: Vec<_> = variables
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    let dir = create_directory().unwrap();
    let child = spawn_own(&arguments, &variables, port, &dir);
    OwnServer {
        server: Arc::new(Server {
            child: Mutex::new(child),
            port,
            dir,
        }),
        arguments,
        variables,
    }
}

pub fn start_cluster(count: usize) -> Vec<OwnServer> {
    start_cluster_with_replicas(count, &[])
}

pub fn start_cluster_with_replicas(primaries: usize, followed: &[usize]) -> Vec<OwnServer> {
    const SLOTS: usize = 16_384;
    let deadline = Instant::now() + 3 * TIMEOUT;
    let count = primaries + followed.len();
    let bus_ports: Vec<_> = (0..count).map(|_| free_port().unwrap()).collect();
    let servers: Vec<_> = bus_ports
        .iter()
        .map(|port| {
            let port = port.to_string();
            let mut arguments = vec!["--cluster-enabled", "yes", "--cluster-port", &port];
            arguments.extend(["--cluster-config-file", "nodes.conf"]);
            arguments.extend(["--cluster-node-timeout", "2000"]);
            start_server_with(&arguments, &[])
        })
        .collect();
    let started = servers.iter().map(|own| own.server.clone());
    CLUSTER_SERVERS.lock().unwrap().extend(started);
    assert_eq!(unsafe { atexit(stop_cluster_servers) }, 0);

    let mut connections: Vec<_> = servers
        .iter()
        .map(|server| server.connect(&format!("server on port {}: ", server.port())))
        .collect();
    for (number, connection) in connections.iter_mut().enumerate() {
        let first = number * SLOTS / primaries;
        let last = (number + 1) * SLOTS / primaries - 1;
        let epoch = number + 1;
        if number < primaries {
            commands::run(
                connection,
                &format!("CLUSTER ADDSLOTSRANGE {first} {last}"),
                OK,
            );
        }
        commands::run(connection, &format!("CLUSTER SET-CONFIG-EPOCH {epoch}"), OK);
    }
    for (server, bus_port) in servers.iter().zip(&bus_ports).skip(1) {
        let port = server.port();
        let meet = format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}");
        commands::run(&mut connections[0], &meet, OK);
    }
    loop {
        let mut ask_all = |question: &[u8]| -> Vec<Vec<u8>> {
            let ask = |connection: &mut Connection| {
                connection.send(&[&request(&[b"CLUSTER", question]), PING].concat());
                let mut reply = Vec::new();
                while !reply.ends_with(PONG) {
                    reply.extend(connection.receive_exactly(1));
                }
                reply
            };
            connections.iter_mut().map(ask).collect()
        };
        let states = ask_all(b"INFO");
        let maps = ask_all(b"SLOTS");
        let ready = states
            .iter()
            .all(|state| String::from_utf8_lossy(state).contains("cluster_state:ok"));
        if ready && maps.iter().all(|map| *map == maps[0]) {
            break;
        }
        assert!(Instant::now() < deadline, "the cluster is not ready");
        sleep(Duration::from_millis(20));
    }
    let (first, replicas) = connections.split_at_mut(primaries);
    for (replica, number) in replicas.iter_mut().zip(followed) {
        let id = ask_text(&mut first[*number], "CLUSTER MYID");
        commands::run(replica, &format!("CLUSTER REPLICATE {}", id.trim()), OK);
    }
    let is_linked = |connection: &mut Connection| {
        ask_text(connection, "INFO replication").contains("master_link_status:up")
    };
    let knows_all = |connection: &mut Connection| {
        let nodes = ask_text(connection, "CLUSTER NODES");
        let has_met = nodes.matches('@').count() == count && !nodes.contains("handshake");
        has_met && nodes.matches("slave").count() == followed.len()
    };
    while !connections[primaries..].iter_mut().all(is_linked)
        || !connections.iter_mut().all(knows_all)
    {
        assert!(Instant::now() < deadline, "the replicas are not ready");
        sleep(Duration::from_millis(20));
    }

    let mut subscribers: Vec<_> = servers
        .iter()
        .map(|server| {
            let mut connection = server.connect("subscriber: ");
            let reply = b"*3\r\n$9\r\nsubscribe\r\n$5\r\nready\r\n:1\r\n";
            commands::run(&mut connection, "SUBSCRIBE ready", reply);
            (connection, String::new())
        })
        .collect();
    loop {
        for (number, connection) in connections.iter_mut().enumerate() {
            commands::run(connection, &format!("PUBLISH ready <{number}>"), b":1\r\n");
        }
        let mut complete = true;
        for (connection, messages) in &mut subscribers {
            let (received, _) = connection.receive_for(Duration::from_millis(10));
            messages.push_str(&String::from_utf8_lossy(&received));
            complete &= (0..count).all(|number| messages.contains(&format!("<{number}>")));
        }
        if complete {
            return servers;
        }
        assert!(
            Instant::now() < deadline,
            "messages do not reach all servers"
        );
    }
}

fn ask_text(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n") {
        head.extend(connection.receive_exactly(1));
    }
    let head = String::from_utf8(head).unwrap();
    let length: usize = head[1..].trim_end().parse().unwrap();
    String::from_utf8(connection.receive_exactly(length + 2)).unwrap()
}

fn spawn_own(arguments: &[String], variables: &[(String, String)], port: u16, dir: &Path) -> Child {
    let mut command = Command::new(binary().unwrap());
    command
        .env_remove("MAX_MEMORY")
        .env_remove("PASSWORD")
        .envs(variables.iter().map(|(name, value)| (name, value)));
    run(command, port, arguments, dir).unwrap()
}

fn binary() -> Result<PathBuf, String> {
    let given = env::var_os("SERVER_BIN").ok_or("SERVER_BIN is not set")?;
    fs::canonicalize(Path::new(REPOSITORY).join(&given)).map_err(|error| {
        format!("cannot find SERVER_BIN {given:?} from the repository root: {error}")
    })
}

fn create_directory() -> Result<PathBuf, String> {
    let number = STARTED.fetch_add(1, Ordering::Relaxed);
    let dir = env::temp_dir().join(format!("hotkeep-tests-{}-{number}", process::id()));
    fs::create_dir(&dir).map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
    Ok(dir)
}

pub fn free_port() -> io::Result<u16> {
    let mut file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(env::temp_dir().join("hotkeep-tests-last-port"))?;
    file.lock()?;
    let mut last = String::new();
    file.read_to_string(&mut last)?;
    let mut port = last.parse().unwrap_or(LAST_PORT);
    loop {
        port = if port < LAST_PORT {
            port + 1
        } else {
            FIRST_PORT
        };
        if TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok() {
            break;
        }
    }
    file.rewind()?;
    write!(file, "{port}")?;
    Ok(port)
}

fn launch(memory_limit: Option<&str>) -> Result<Server, String> {
    let binary = binary()?;
    let dir = create_directory()?;
    spawn(binary, dir.clone(), memory_limit).map_err(|error| {
        let _ = fs::remove_dir_all(&dir);
        format!("cannot start the server: {error}")
    })
}

fn start() -> Result<Server, String> {
    let deadline = Instant::now() + TIMEOUT;
    let server = loop {
        let server = launch(MAX_MEMORY.get().copied())?;
        let Err(error) = server.wait_until_it_answers() else {
            break server;
        };
        let is_taken = String::from_utf8_lossy(&server.log()).contains(PORT_TAKEN);
        server.stop();
        if !is_taken || Instant::now() > deadline {
            return Err(error);
        }
    };
    if unsafe { atexit(stop_at_exit) } != 0 {
        server.stop();
        return Err("cannot register the stop of the server".into());
    }
    Ok(server)
}

fn spawn(binary: PathBuf, dir: PathBuf, memory_limit: Option<&str>) -> io::Result<Server> {
    let port = free_port()?;
    let mut command = match OPEN_FILES.get() {
        Some(limit) => {
            let mut shell = Command::new("sh");
            let script = format!("ulimit -n {limit} && exec \"$0\" \"$@\"");
            shell.arg("-c").arg(script).arg(binary);
            shell
        }
        None => Command::new(binary),
    };
    match memory_limit {
        Some(limit) => command.env("MAX_MEMORY", limit),
        None => command.env_remove("MAX_MEMORY"),
    };
    match PASSWORD.get() {
        Some(password) => command.env("PASSWORD", password),
        None => command.env_remove("PASSWORD"),
    };
    Ok(Server {
        child: Mutex::new(run(command, port, &[], &dir)?),
        port,
        dir,
    })
}

fn run(mut command: Command, port: u16, arguments: &[String], dir: &Path) -> io::Result<Child> {
    let log = File::options()
        .create(true)
        .append(true)
        .open(dir.join("log"))?;
    let has_file = arguments
        .first()
        .is_some_and(|word| !word.starts_with("--"));
    let (file, arguments) = arguments.split_at(usize::from(has_file));
    command
        .args(file)
        .args(["--port", &port.to_string()])
        .args(arguments)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()
}

extern "C" fn stop_at_exit() {
    let Some(Ok(server)) = SERVER.get() else {
        return;
    };
    let failure = server
        .check()
        .err()
        .map(|error| format!("{error}; {}", server.condition()));
    server.stop();
    if let Some(failure) = failure {
        eprintln!("the server failed the check after the tests: {failure}");
        unsafe { _exit(1) }
    }
}

extern "C" fn stop_cluster_servers() {
    for server in CLUSTER_SERVERS.lock().unwrap().iter() {
        server.stop();
    }
}

impl Server {
    pub fn connect(&self) -> io::Result<TcpStream> {
        self.connect_at(Ipv4Addr::LOCALHOST.into())
    }

    pub fn connect_at(&self, address: IpAddr) -> io::Result<TcpStream> {
        let address = SocketAddr::from((address, self.port));
        let stream = TcpStream::connect_timeout(&address, TIMEOUT)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        stream.set_nodelay(true)?;
        Ok(stream)
    }

    pub fn condition(&self) -> String {
        sleep(Duration::from_millis(100));
        let state = match self.child.lock().unwrap().try_wait() {
            Ok(None) => "the server is still running".into(),
            Ok(Some(status)) => format!("the server died: {status}"),
            Err(error) => format!("the state of the server is unknown: {error}"),
        };
        let log = self.log();
        let end = &log[log.len().saturating_sub(LOG_LIMIT)..];
        format!("{state}\nend of its log:\n{}", String::from_utf8_lossy(end))
    }

    pub fn log(&self) -> Vec<u8> {
        fs::read(self.dir.join("log")).unwrap_or_default()
    }

    fn listens(&self) -> bool {
        let id = self.child.lock().unwrap().id();
        let address = format!(":{:04X}", self.port);
        let first = File::open("/proc/net/tcp").unwrap();
        let mut sockets = Vec::new();
        for table in [first].into_iter().chain(File::open("/proc/net/tcp6")) {
            for line in BufReader::new(table).lines().skip(1) {
                let line = line.unwrap();
                let fields: Vec<_> = line.split_whitespace().collect();
                if fields[3] != "0A" {
                    break;
                }
                if fields[1].ends_with(&address) {
                    sockets.push(PathBuf::from(format!("socket:[{}]", fields[9])));
                }
            }
        }
        let files = fs::read_dir(format!("/proc/{id}/fd"));
        files.is_ok_and(|files| {
            files
                .flatten()
                .filter_map(|file| fs::read_link(file.path()).ok())
                .any(|target| sockets.contains(&target))
        })
    }

    // The server opens its addresses one after another. It catches SIGTERM only when
    // all of them are open.
    fn catches_the_end(&self) -> bool {
        let id = self.child.lock().unwrap().id();
        let status = fs::read_to_string(format!("/proc/{id}/status")).unwrap_or_default();
        let caught = status.lines().find_map(|line| line.strip_prefix("SigCgt:"));
        let caught = caught.and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok());
        caught.is_some_and(|mask| mask >> (TERMINATE - 1) & 1 == 1)
    }

    fn is_alive(&self) -> bool {
        matches!(self.child.lock().unwrap().try_wait(), Ok(None))
    }

    fn ask(&self, request: &[u8], length: usize) -> io::Result<Vec<u8>> {
        let mut stream = self.connect()?;
        stream.write_all(request)?;
        let mut reply = Vec::new();
        let mut buffer = [0; 64];
        while reply.len() < length {
            match stream.read(&mut buffer)? {
                0 => break,
                count => reply.extend_from_slice(&buffer[..count]),
            }
        }
        Ok(reply)
    }

    pub fn check(&self) -> Result<(), String> {
        let (question, answer) = match PASSWORD.get() {
            Some(password) if !password.is_empty() => {
                let login = request(&[b"AUTH", password.as_bytes()]);
                ([&login, PING].concat(), [OK, PONG].concat())
            }
            _ => (PING.to_vec(), PONG.to_vec()),
        };
        let reply = self.ask(&question, answer.len());
        let reply = reply.map_err(|error| error.to_string())?;
        if reply != answer {
            return Err(format!(
                "\"{}\" was answered \"{}\"",
                question.escape_ascii(),
                reply.escape_ascii()
            ));
        }
        if !self.is_alive() {
            return Err("PING was answered, but the server has exited".into());
        }
        Ok(())
    }

    fn wait_until_it_answers(&self) -> Result<(), String> {
        let deadline = Instant::now() + TIMEOUT;
        while let Err(error) = self.check() {
            if !self.is_alive() || Instant::now() > deadline {
                return Err(format!(
                    "the server did not start: {error}; {}",
                    self.condition()
                ));
            }
            sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    fn stop(&self) {
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl OwnServer {
    pub fn connect(&self, name: &str) -> Connection {
        connection::connect_to(&self.server, name)
    }

    pub fn connect_at(&self, address: &str) -> io::Result<Connection> {
        let stream = self.server.connect_at(address.parse().unwrap())?;
        Ok(connection::over(&self.server, stream, address))
    }

    pub fn port(&self) -> u16 {
        self.server.port
    }

    pub fn log(&self) -> String {
        String::from_utf8_lossy(&self.server.log()).into()
    }

    pub fn ended(&self) -> Option<ExitStatus> {
        self.server.child.lock().unwrap().try_wait().unwrap()
    }

    pub fn kill(&self) {
        let mut child = self.server.child.lock().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
    }

    pub fn pause(&self) {
        let child = self.server.child.lock().unwrap();
        let stopped = unsafe {
            kill(child.id() as i32, STOP) == 0
                && waitid(ONE_PROCESS, child.id(), null_mut(), UNTIL_STOPPED) == 0
        };
        assert!(stopped, "cannot pause the server");
    }

    pub fn go_on(&self) {
        let child = self.server.child.lock().unwrap();
        let continued = unsafe { kill(child.id() as i32, CONTINUE) == 0 };
        assert!(continued, "cannot continue the server");
    }

    pub fn start_again(&self) {
        self.kill();
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let old_log = self.server.log().len();
            let child = spawn_own(
                &self.arguments,
                &self.variables,
                self.port(),
                &self.server.dir,
            );
            *self.server.child.lock().unwrap() = child;
            if self.comes_up(old_log, deadline) {
                return;
            }
            sleep(Duration::from_millis(10));
        }
    }

    fn comes_up(&self, old_log: usize, deadline: Instant) -> bool {
        while !(self.server.listens() && self.server.catches_the_end()) {
            let in_time = Instant::now() < deadline;
            if !self.server.is_alive() {
                let log = self.server.log();
                let taken = String::from_utf8_lossy(&log[old_log..]).contains(PORT_TAKEN);
                assert!(taken && in_time, "the server did not start");
                return false;
            }
            assert!(in_time, "the server did not start in time");
            sleep(Duration::from_millis(10));
        }
        true
    }
}

impl Drop for OwnServer {
    fn drop(&mut self) {
        if panicking() {
            let condition = self.server.condition();
            eprintln!("server on port {}: {condition}", self.port());
        }
        self.server.stop();
    }
}
