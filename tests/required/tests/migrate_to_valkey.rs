use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::thread::{JoinHandle, spawn};
use support::{MISSING, OK, bulk, get, on_connection, run};

const UNREAD: &[u8] = b"-ERR DUMP payload version or checksum are wrong\r\n";
const OWN_FORM: u8 = 1;

fn read_line(stream: &mut BufReader<TcpStream>) -> Option<usize> {
    let mut line = String::new();
    stream.read_line(&mut line).unwrap();
    line.trim_end().get(1..)?.parse().ok()
}

fn read_request(stream: &mut BufReader<TcpStream>) -> Option<Vec<Vec<u8>>> {
    let count = read_line(stream)?;
    let words = (0..count).map(|_| {
        let length = read_line(stream).unwrap();
        let mut word = vec![0; length + 2];
        stream.read_exact(&mut word).unwrap();
        word.truncate(length);
        word
    });
    Some(words.collect())
}

fn answer(words: &[Vec<u8>], taken: &mut Vec<Vec<u8>>) -> &'static [u8] {
    if !words[0].starts_with(b"RESTORE") {
        return OK;
    }
    if words[3][0] == OWN_FORM {
        return UNREAD;
    }
    taken.push(words[1].clone());
    OK
}

fn take_keys(target: &TcpListener, count: usize) -> Vec<Vec<u8>> {
    let mut stream = BufReader::new(target.accept().unwrap().0);
    let mut taken = Vec::new();
    while taken.len() < count
        && let Some(words) = read_request(&mut stream)
    {
        let reply = answer(&words, &mut taken);
        stream.get_mut().write_all(reply).unwrap();
    }
    taken
}

fn start_target(count: usize) -> (u16, JoinHandle<Vec<Vec<u8>>>) {
    let target = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = target.local_addr().unwrap().port();
    (port, spawn(move || take_keys(&target, count)))
}

#[test]
fn keys_move_to_a_server_that_reads_only_the_form_of_valkey() {
    on_connection(|connection| {
        run(connection, "MSET valkey:1 a valkey:2 b", OK);
        run(connection, "HSET valkey:3 f v", b":1\r\n");
        let (port, target) = start_target(3);
        let keys = "valkey:1 valkey:2 valkey:3";
        let line = format!("MIGRATE 127.0.0.1 {port}  0 4000 KEYS {keys}");
        run(connection, &line, OK);
        let taken = target.join().unwrap();
        assert_eq!(
            taken,
            keys.split(' ').map(str::as_bytes).collect::<Vec<_>>()
        );
        run(connection, &format!("EXISTS {keys}"), b":0\r\n");
    });
}

#[test]
fn a_copy_stays_when_it_goes_to_valkey() {
    on_connection(|connection| {
        run(connection, "SET valkey:copied value", OK);
        let (port, target) = start_target(1);
        let line = format!("MIGRATE 127.0.0.1 {port} valkey:copied 0 4000 COPY");
        run(connection, &line, OK);
        assert_eq!(target.join().unwrap(), [b"valkey:copied"]);
        get(connection, b"valkey:copied", &bulk(b"value"));
        get(connection, b"valkey:missing", MISSING);
    });
}
