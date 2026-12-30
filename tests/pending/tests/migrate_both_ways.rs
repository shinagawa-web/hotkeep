use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::{Duration, Instant};
use support::{request, start_server};

const PAUSE: Duration = Duration::from_millis(20);
const TIME_TO_WRITE: Duration = Duration::from_secs(1);
const TIMEOUT: Duration = Duration::from_secs(5);

fn read_reply(stream: &mut BufReader<TcpStream>) -> String {
    let mut line = String::new();
    stream.read_line(&mut line).unwrap();
    line.trim_end().into()
}

fn send(stream: &mut BufReader<TcpStream>, line: &str) {
    let bytes = format!("{line}\r\n");
    stream.get_mut().write_all(bytes.as_bytes()).unwrap();
}

fn ask(stream: &mut BufReader<TcpStream>, line: &str) -> String {
    send(stream, line);
    read_reply(stream)
}

fn over(stream: TcpStream) -> BufReader<TcpStream> {
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    stream.set_nodelay(true).unwrap();
    BufReader::new(stream)
}

fn read_request(stream: &mut BufReader<TcpStream>) -> Option<Vec<u8>> {
    let mut first = String::new();
    stream.read_line(&mut first).unwrap();
    let count: usize = first.trim_end().strip_prefix('*')?.parse().unwrap();
    let mut name = Vec::new();
    for number in 0..count {
        let length = read_reply(stream);
        let length: usize = length.strip_prefix('$').unwrap().parse().unwrap();
        let mut word = vec![0; length + 2];
        stream.read_exact(&mut word).unwrap();
        if number == 0 {
            word.truncate(length);
            name = word;
        }
    }
    Some(name)
}

fn expect_request(stream: &mut BufReader<TcpStream>, name: &str) {
    assert_eq!(read_request(stream).as_deref(), Some(name.as_bytes()));
}

fn has_bytes(stream: &mut BufReader<TcpStream>, limit: Duration) -> bool {
    stream.get_ref().set_read_timeout(Some(limit)).unwrap();
    let is_there = stream.fill_buf().is_ok();
    stream.get_ref().set_read_timeout(Some(TIMEOUT)).unwrap();
    is_there
}

fn is_sent_again(target: &mut BufReader<TcpStream>, mover: &mut BufReader<TcpStream>) -> bool {
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        if has_bytes(target, PAUSE) {
            return true;
        }
        if has_bytes(mover, PAUSE) {
            return false;
        }
    }
    panic!("the key is neither sent again nor moved");
}

fn dump(stream: &mut BufReader<TcpStream>, key: &str) -> Vec<u8> {
    let length = ask(stream, &format!("DUMP {key}"));
    let length: usize = length.strip_prefix('$').unwrap().parse().unwrap();
    let mut bytes = vec![0; length + 2];
    stream.read_exact(&mut bytes).unwrap();
    bytes.truncate(length);
    bytes
}

#[test]
fn a_key_is_restored_while_a_changed_key_is_sent_again() {
    let target = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = target.local_addr().unwrap().port();
    let server = start_server();
    let connect = || over(TcpStream::connect((Ipv4Addr::LOCALHOST, server.port())).unwrap());
    let [mut mover, mut writer, mut other] = [(); 3].map(|()| connect());
    assert_eq!(ask(&mut mover, "SET leaving 1"), "+OK");
    let value = dump(&mut mover, "leaving");
    send(
        &mut mover,
        &format!("MIGRATE 127.0.0.1 {port} leaving 0 20000"),
    );
    let mut taken = over(target.accept().unwrap().0);
    expect_request(&mut taken, "SELECT");
    send(&mut taken, "+OK");
    expect_request(&mut taken, "RESTORE");
    send(&mut writer, "INCR leaving");
    has_bytes(&mut writer, TIME_TO_WRITE);
    send(&mut taken, "+OK");
    let is_again = is_sent_again(&mut taken, &mut mover);
    let restore = request(&[b"RESTORE", b"arrived", b"0", &value]);
    other.get_mut().write_all(&restore).unwrap();
    assert_eq!(read_reply(&mut other), "+OK");
    if is_again {
        expect_request(&mut taken, "RESTORE");
        send(&mut taken, "+OK");
    }
    assert_eq!(read_reply(&mut mover), "+OK");
}
