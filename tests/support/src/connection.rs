use crate::server::{Server, TIMEOUT, shared};
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

const SILENCE: Duration = Duration::from_millis(100);
const SHORT: usize = 1024;
const AROUND: usize = 16;

pub struct Connection {
    server: &'static Server,
    stream: TcpStream,
}

#[derive(Debug, PartialEq)]
enum End {
    Full,
    Closed,
    TimedOut,
}

pub fn on_connection(exchanges: impl FnOnce(&mut Connection)) {
    let mut connection = connect();
    exchanges(&mut connection);
    connection.expect_nothing_more();
}

pub fn until_closed(exchanges: impl FnOnce(&mut Connection)) {
    let mut connection = connect();
    exchanges(&mut connection);
    connection.expect_closed();
}

fn first_difference(expected: &[u8], received: &[u8]) -> usize {
    let same = expected.iter().zip(received).take_while(|(a, b)| a == b);
    same.count()
}

fn shown(bytes: &[u8], position: usize) -> String {
    let length = bytes.len();
    if length <= SHORT {
        return format!("\"{}\"", bytes.escape_ascii());
    }
    let start = position.saturating_sub(AROUND);
    let end = length.min(position + AROUND);
    format!(
        "{length} bytes, first difference at {position}, bytes {start}..{end} \"{}\"",
        bytes[start..end].escape_ascii()
    )
}

fn connect() -> Connection {
    let server = shared();
    match server.connect() {
        Ok(stream) => Connection { server, stream },
        Err(error) => panic!("cannot connect: {error}; {}", server.condition()),
    }
}

impl Connection {
    pub fn send(&mut self, bytes: &[u8]) {
        if let Err(error) = self.stream.write_all(bytes) {
            panic!("cannot send: {error}; {}", self.server.condition());
        }
    }

    pub fn expect_reply(&mut self, expected: &[u8]) {
        self.expect(expected, End::Full, expected.len(), TIMEOUT);
    }

    pub fn expect_nothing_more(&mut self) {
        self.expect(b"", End::TimedOut, 1, SILENCE);
    }

    fn expect_closed(&mut self) {
        self.expect(b"", End::Closed, 1, TIMEOUT);
    }

    fn expect(&mut self, bytes: &[u8], end: End, limit: usize, timeout: Duration) {
        let (received, actual_end) = self.receive(limit, timeout);
        if received != bytes || actual_end != end {
            let position = first_difference(bytes, &received);
            panic!(
                "expected {} ({end:?}), received {} ({actual_end:?}); {}",
                shown(bytes, position),
                shown(&received, position),
                self.server.condition()
            );
        }
    }

    fn receive(&mut self, limit: usize, timeout: Duration) -> (Vec<u8>, End) {
        let deadline = Instant::now() + timeout;
        let mut received = vec![0; limit];
        let mut length = 0;
        let end = loop {
            if length == limit {
                break End::Full;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break End::TimedOut;
            }
            self.stream.set_read_timeout(Some(left)).unwrap();
            match self.stream.read(&mut received[length..]) {
                Ok(0) => break End::Closed,
                Ok(count) => length += count,
                Err(error) => match error.kind() {
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted => {}
                    ErrorKind::ConnectionReset => break End::Closed,
                    _ => panic!("cannot receive: {error}; {}", self.server.condition()),
                },
            }
        };
        received.truncate(length);
        (received, end)
    }
}
