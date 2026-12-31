use crate::{Connection, OK, exchange, request, server_memory};
use std::iter;
use std::ops::Range;

const BATCH_BYTES: usize = 32 * 1024;
const BATCH_KEYS: usize = 500;
const STEPS: usize = 20;

pub fn key(name: &str, number: usize) -> Vec<u8> {
    format!("{name}:{number}").into_bytes()
}

pub fn padded(number: usize, size: usize) -> Vec<u8> {
    let digits = number.to_string();
    let mut bytes = vec![b'0'; size];
    bytes[size - digits.len()..].copy_from_slice(digits.as_bytes());
    bytes
}

pub fn set_many(connection: &mut Connection, name: &str, numbers: Range<usize>, size: usize) {
    let value = vec![b'v'; size];
    let batch = (BATCH_BYTES / (size + 1)).clamp(1, BATCH_KEYS);
    for start in numbers.clone().step_by(batch) {
        let numbers = start..numbers.end.min(start + batch);
        let count = numbers.len();
        let requests: Vec<_> = numbers
            .map(|number| request(&[b"SET", &key(name, number), &value]))
            .collect();
        exchange(connection, &requests.concat(), &OK.repeat(count));
    }
}

pub fn set_many_within(
    bound: usize,
    connection: &mut Connection,
    name: &str,
    numbers: Range<usize>,
    size: usize,
) {
    let step = numbers.len().div_ceil(STEPS);
    for start in numbers.clone().step_by(step) {
        let end = numbers.end.min(start + step);
        set_many(connection, name, start..end, size);
        let memory = server_memory();
        println!("the server uses {memory} bytes of memory");
        assert!(memory < bound, "the server uses {memory} bytes of memory");
    }
    exchange(connection, &request(&[b"PING"]), b"+PONG\r\n");
}

pub fn count_present(connection: &mut Connection, name: &str, numbers: Range<usize>) -> usize {
    let mut present = 0;
    for start in numbers.clone().step_by(BATCH_KEYS) {
        let numbers = start..numbers.end.min(start + BATCH_KEYS);
        let keys: Vec<_> = numbers.map(|number| key(name, number)).collect();
        let words = iter::once(&b"EXISTS"[..]).chain(keys.iter().map(Vec::as_slice));
        connection.send(&request(&words.collect::<Vec<_>>()));
        present += receive_number(connection);
    }
    present
}

fn receive_number(connection: &mut Connection) -> usize {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let line = String::from_utf8(line).unwrap();
    let number = line.strip_prefix(':').map(|rest| rest.trim_end().parse());
    match number {
        Some(Ok(number)) => number,
        _ => panic!("expected a number, received {line:?}"),
    }
}
