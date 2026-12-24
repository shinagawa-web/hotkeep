use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::thread::sleep;
use std::time::{Duration, Instant};
use std::{env, process};

pub const TIMEOUT: Duration = Duration::from_secs(5);

const VALKEY_OPTIONS: [&str; 4] = ["--bind", "127.0.0.1", "--save", ""];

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

pub fn shared() -> &'static Server {
    match SERVER.get_or_init(start) {
        Ok(server) => server,
        Err(error) => panic!("{error}"),
    }
}

fn start() -> Result<Server, String> {
    let binary = env::var_os("SERVER_BIN").ok_or("SERVER_BIN is not set")?;
    let dir = env::temp_dir().join(format!("hotkeep-tests-{}", process::id()));
    let server = spawn(binary.into(), dir.clone()).map_err(|error| {
        let _ = fs::remove_dir_all(&dir);
        format!("cannot start the server: {error}")
    })?;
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

fn spawn(binary: PathBuf, dir: PathBuf) -> io::Result<Server> {
    fs::create_dir(&dir)?;
    let log = File::create(dir.join("log"))?;
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
        .local_addr()?
        .port();
    let child = Command::new(binary)
        .args(["--port", &port.to_string()])
        .args(VALKEY_OPTIONS)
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
        .answers()
        .err()
        .map(|error| format!("{error}; {}", server.condition()));
    server.stop();
    if let Some(failure) = failure {
        eprintln!("the server did not answer after the tests: {failure}");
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
        match self.child.lock().unwrap().try_wait() {
            Ok(None) => "the server is still running".into(),
            Ok(Some(status)) => {
                let log = fs::read(self.dir.join("log")).unwrap_or_default();
                format!(
                    "the server died: {status}\n{}",
                    String::from_utf8_lossy(&log)
                )
            }
            Err(error) => format!("the state of the server is unknown: {error}"),
        }
    }

    fn answers(&self) -> io::Result<()> {
        let mut stream = self.connect()?;
        stream.write_all(b"*1\r\n$4\r\nPING\r\n")?;
        stream.read_exact(&mut [0])
    }

    fn wait_until_it_answers(&self) -> Result<(), String> {
        let deadline = Instant::now() + TIMEOUT;
        while let Err(error) = self.answers() {
            let died = !matches!(self.child.lock().unwrap().try_wait(), Ok(None));
            if died || Instant::now() > deadline {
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
