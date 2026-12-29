use crate::{OK, request};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::sleep;
use std::time::{Duration, Instant};
use std::{env, process};

pub const TIMEOUT: Duration = Duration::from_secs(5);

const LOG_LIMIT: usize = 4096;
pub const PING: &[u8] = b"*1\r\n$4\r\nPING\r\n";
pub const PONG: &[u8] = b"+PONG\r\n";
const REPOSITORY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

static OPEN_FILES: OnceLock<usize> = OnceLock::new();
static MAX_MEMORY: OnceLock<&str> = OnceLock::new();
static PASSWORD: OnceLock<&str> = OnceLock::new();
static STARTED: AtomicUsize = AtomicUsize::new(0);
static SERVER: OnceLock<Result<Server, String>> = OnceLock::new();

unsafe extern "C" {
    fn atexit(callback: extern "C" fn()) -> i32;
    fn _exit(status: i32) -> !;
}

pub struct Server {
    child: Mutex<Child>,
    port: u16,
    dir: PathBuf,
}

#[derive(Debug)]
pub enum Start {
    Answers,
    Ends(ExitStatus),
}

pub fn shared() -> &'static Server {
    match SERVER.get_or_init(start) {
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

fn launch(memory_limit: Option<&str>) -> Result<Server, String> {
    let given = env::var_os("SERVER_BIN").ok_or("SERVER_BIN is not set")?;
    let binary = fs::canonicalize(Path::new(REPOSITORY).join(&given)).map_err(|error| {
        format!("cannot find SERVER_BIN {given:?} from the repository root: {error}")
    })?;
    let number = STARTED.fetch_add(1, Ordering::Relaxed);
    let dir = env::temp_dir().join(format!("hotkeep-tests-{}-{number}", process::id()));
    fs::create_dir(&dir).map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
    spawn(binary, dir.clone(), memory_limit).map_err(|error| {
        let _ = fs::remove_dir_all(&dir);
        format!("cannot start the server: {error}")
    })
}

fn start() -> Result<Server, String> {
    let server = launch(MAX_MEMORY.get().copied())?;
    if let Err(error) = server.wait_until_it_answers() {
        server.stop();
        return Err(error);
    }
    if unsafe { atexit(stop_at_exit) } != 0 {
        server.stop();
        return Err("cannot register the stop of the server".into());
    }
    Ok(server)
}

fn spawn(binary: PathBuf, dir: PathBuf, memory_limit: Option<&str>) -> io::Result<Server> {
    let log = File::create(dir.join("log"))?;
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
        .local_addr()?
        .port();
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
    let child = command
        .args(["--port", &port.to_string()])
        .current_dir(&dir)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    Ok(Server {
        child: Mutex::new(child),
        port,
        dir,
    })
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

impl Server {
    pub fn connect(&self) -> io::Result<TcpStream> {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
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
