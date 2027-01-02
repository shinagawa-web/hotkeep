use crate::server::{PING, PONG, Server, TIMEOUT, shared};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::thread::scope;
use std::time::{Duration, Instant};

const SILENCE: Duration = Duration::from_millis(100);
const BLOCKED: Duration = Duration::from_millis(500);
const ANSWERS: [&[u8]; 4] = [
    PONG,
    b"+QUEUED\r\n",
    b"*2\r\n$4\r\npong\r\n$0\r\n\r\n",
    b"-NOAUTH Authentication required.\r\n",
];
const RECEIVE_LIMIT: usize = 1024 * 1024;
const READ_AHEAD: usize = 64 * 1024;
const READ_FEW: usize = 1024;
const SHORT: usize = 1024;
const AROUND: usize = 16;

pub struct Connection {
    name: String,
    server: Arc<Server>,
    stream: BufReader<TcpStream>,
}

#[derive(Debug, PartialEq)]
enum End {
    Full,
    Closed,
    TimedOut,
}

pub fn on_connection(exchanges: impl FnOnce(&mut Connection)) {
    let mut connection = connect("");
    exchanges(&mut connection);
    connection.expect_only_an_answer();
}

pub fn on_connections(count: usize, exchanges: impl FnOnce(&mut [Connection])) {
    let mut connections: Vec<_> = (0..count)
        .map(|number| connect(&format!("connection {number}: ")))
        .collect();
    exchanges(&mut connections);
    for connection in &mut connections {
        connection.finish_sending();
        connection.expect_closed();
    }
}

pub fn until_closed(exchanges: impl FnOnce(&mut Connection)) {
    let mut connection = connect("");
    exchanges(&mut connection);
    connection.expect_closed();
}

pub fn then_disconnect(exchanges: impl FnOnce(&mut Connection)) {
    exchanges(&mut connect(""));
}

pub fn then_reset(exchanges: impl FnOnce(&mut Connection)) {
    let mut connection = connect("");
    connection.leave_a_reply_unread();
    exchanges(&mut connection);
}

pub fn first_difference(expected: &[u8], received: &[u8]) -> usize {
    let same = expected.iter().zip(received).take_while(|(a, b)| a == b);
    same.count()
}

pub fn shown(bytes: &[u8], position: usize) -> String {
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

pub fn connect(name: &str) -> Connection {
    connect_to(shared(), name)
}

pub fn connect_to(server: &Arc<Server>, name: &str) -> Connection {
    match server.connect() {
        Ok(stream) => over(server, stream, name),
        Err(error) => panic!("{name}cannot connect: {error}; {}", server.condition()),
    }
}

pub fn over(server: &Arc<Server>, stream: TcpStream, name: &str) -> Connection {
    Connection {
        name: name.into(),
        server: server.clone(),
        stream: BufReader::with_capacity(READ_FEW, stream),
    }
}

impl Connection {
    pub fn read_ahead(&mut self) {
        let stream = self.stream.get_ref().try_clone().unwrap();
        self.stream = BufReader::with_capacity(READ_AHEAD, stream);
    }

    pub fn send(&mut self, bytes: &[u8]) {
        if let Err(error) = self.stream.get_mut().write_all(bytes) {
            self.fail(&format!("cannot send: {error}"));
        }
    }

    pub fn send_if_taken(&mut self, bytes: &[u8]) -> bool {
        self.stream
            .get_ref()
            .set_write_timeout(Some(BLOCKED))
            .unwrap();
        match self.stream.get_mut().write_all(bytes) {
            Ok(()) => true,
            Err(error) => match error.kind() {
                ErrorKind::WouldBlock
                | ErrorKind::TimedOut
                | ErrorKind::BrokenPipe
                | ErrorKind::ConnectionReset => false,
                _ => self.fail(&format!("cannot send: {error}")),
            },
        }
    }

    pub fn is_answered(&mut self) -> bool {
        self.send_if_taken(PING) && self.receive(PONG.len(), BLOCKED).0 == PONG
    }

    pub fn while_sending(&mut self, bytes: &[u8], exchanges: impl FnOnce(&mut Connection)) {
        let mut sender = Connection {
            name: self.name.clone(),
            server: self.server.clone(),
            stream: BufReader::with_capacity(0, self.stream.get_ref().try_clone().unwrap()),
        };
        scope(|scope| {
            scope.spawn(move || sender.send(bytes));
            exchanges(self);
        });
    }

    pub fn finish_sending(&mut self) {
        if let Err(error) = self.stream.get_ref().shutdown(Shutdown::Write) {
            self.fail(&format!("cannot finish sending: {error}"));
        }
    }

    pub fn receive_for(&mut self, time: Duration) -> (Vec<u8>, bool) {
        let (received, end) = self.receive(RECEIVE_LIMIT, time);
        (received, end == End::Closed)
    }

    pub fn receive_exactly(&mut self, length: usize) -> Vec<u8> {
        self.receive_exactly_within(length, TIMEOUT)
    }

    pub fn receive_exactly_within(&mut self, length: usize, limit: Duration) -> Vec<u8> {
        let (received, end) = self.receive(length, limit);
        if end != End::Full {
            self.fail(&format!(
                "expected {length} bytes, received {} ({end:?})",
                shown(&received, received.len())
            ));
        }
        received
    }

    pub fn expect_reply(&mut self, expected: &[u8]) {
        self.expect_reply_within(expected, TIMEOUT);
    }

    pub fn expect_reply_within(&mut self, expected: &[u8], limit: Duration) {
        self.expect(expected, End::Full, expected.len(), limit);
    }

    pub fn expect_nothing_more(&mut self) {
        self.expect(b"", End::TimedOut, 1, SILENCE);
    }

    fn expect_only_an_answer(&mut self) {
        self.send(PING);
        self.finish_sending();
        let (received, end) = self.receive(RECEIVE_LIMIT, TIMEOUT);
        if !ANSWERS.contains(&&*received) || end != End::Closed {
            self.fail(&format!(
                "expected only an answer to PING, received {} ({end:?})",
                shown(&received, 0)
            ));
        }
    }

    fn leave_a_reply_unread(&mut self) {
        self.send(PING);
        match self.stream.get_ref().peek(&mut [0]) {
            Ok(1) => {}
            other => self.fail(&format!("no reply to leave unread: {other:?}")),
        }
    }

    fn fail(&self, problem: &str) -> ! {
        panic!("{}{problem}; {}", self.name, self.server.condition());
    }

    fn expect_closed(&mut self) {
        self.expect(b"", End::Closed, 1, TIMEOUT);
    }

    fn expect(&mut self, bytes: &[u8], end: End, limit: usize, timeout: Duration) {
        let (received, actual_end) = self.receive(limit, timeout);
        if received != bytes || actual_end != end {
            let position = first_difference(bytes, &received);
            self.fail(&format!(
                "expected {} ({end:?}), received {} ({actual_end:?})",
                shown(bytes, position),
                shown(&received, position)
            ));
        }
    }

    fn receive(&mut self, limit: usize, timeout: Duration) -> (Vec<u8>, End) {
        // Many tests read a line one byte at a time, so this asks for no time.
        if let Some(ready) = self.stream.buffer().get(..limit) {
            let received = ready.to_vec();
            self.stream.consume(limit);
            return (received, End::Full);
        }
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
            if self.stream.buffer().is_empty() {
                self.stream.get_ref().set_read_timeout(Some(left)).unwrap();
            }
            match self.stream.read(&mut received[length..]) {
                Ok(0) => break End::Closed,
                Ok(count) => length += count,
                Err(error) => match error.kind() {
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted => {}
                    ErrorKind::ConnectionReset => break End::Closed,
                    _ => self.fail(&format!("cannot receive: {error}")),
                },
            }
        };
        received.truncate(length);
        (received, end)
    }
}
