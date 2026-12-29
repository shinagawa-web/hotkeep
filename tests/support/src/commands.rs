use crate::connection::{first_difference, shown};
use crate::{Connection, on_connection};

pub const OK: &[u8] = b"+OK\r\n";
pub const MISSING: &[u8] = b"$-1\r\n";

pub fn bulk(bytes: &[u8]) -> Vec<u8> {
    let mut bulk = Vec::new();
    add_bulk(&mut bulk, bytes);
    bulk
}

fn add_bulk(to: &mut Vec<u8>, bytes: &[u8]) {
    to.extend_from_slice(format!("${}\r\n", bytes.len()).as_bytes());
    to.extend_from_slice(bytes);
    to.extend_from_slice(b"\r\n");
}

pub fn array(values: &[impl AsRef<[u8]>]) -> Vec<u8> {
    let mut array = format!("*{}\r\n", values.len()).into_bytes();
    for value in values {
        add_bulk(&mut array, value.as_ref());
    }
    array
}

pub fn request(arguments: &[&[u8]]) -> Vec<u8> {
    let mut request = format!("*{}\r\n", arguments.len()).into_bytes();
    for argument in arguments {
        add_bulk(&mut request, argument);
    }
    request
}

pub fn exchange(connection: &mut Connection, request: &[u8], reply: &[u8]) {
    connection.send(request);
    connection.expect_reply(reply);
}

pub fn set(connection: &mut Connection, key: &[u8], value: &[u8]) {
    exchange(connection, &request(&[b"SET", key, value]), OK);
}

pub fn get(connection: &mut Connection, key: &[u8], reply: &[u8]) {
    exchange(connection, &request(&[b"GET", key]), reply);
}

pub fn run(connection: &mut Connection, line: &str, reply: &[u8]) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    exchange(connection, &request(&words), reply);
}

pub fn check(steps: &[(&str, &[u8])]) {
    on_connection(|connection| {
        for (line, reply) in steps {
            run(connection, line, reply);
        }
    });
}

pub fn expect_seconds_left(connection: &mut Connection, key: &str, most: u64) {
    connection.send(&request(&[b"TTL", key.as_bytes()]));
    let reply = connection.receive_exactly(format!(":{most}\r\n").len());
    let text = String::from_utf8_lossy(&reply);
    let seconds = text.trim_start_matches(':').trim_end().parse();
    assert!(
        seconds.is_ok_and(|seconds| (most - 1000..=most).contains(&seconds)),
        "expected at most {most} seconds left, received {text:?}"
    );
}

pub fn expect_list(connection: &mut Connection, key: &[u8], values: &[impl AsRef<[u8]>]) {
    let lrange = request(&[b"LRANGE", key, b"0", b"-1"]);
    exchange(connection, &lrange, &array(values));
}

pub fn expect_set(connection: &mut Connection, key: &[u8], members: &[impl AsRef<[u8]>]) {
    connection.send(&request(&[b"SMEMBERS", key]));
    let start = format!("*{}\r\n", members.len());
    expect_members(connection, start.as_bytes(), members);
}

pub fn expect_members(connection: &mut Connection, start: &[u8], members: &[impl AsRef<[u8]>]) {
    connection.expect_reply(start);
    let mut expected: Vec<_> = members.iter().map(|member| bulk(member.as_ref())).collect();
    let in_order = expected.concat();
    let reply = connection.receive_exactly(in_order.len());
    if reply == in_order {
        return;
    }
    let mut rest = reply.as_slice();
    let mut received: Vec<_> = members.iter().map(|_| next_bulk(&mut rest)).collect();
    expected.sort();
    received.sort();
    for (expected, received) in expected.iter().zip(received) {
        assert!(
            expected == received,
            "expected the member {}, received {}",
            shown(expected, first_difference(expected, received)),
            shown(received, first_difference(expected, received))
        );
    }
}

pub fn hgetall(
    connection: &mut Connection,
    key: &[u8],
    fields: &[(impl AsRef<[u8]>, impl AsRef<[u8]>)],
) {
    connection.send(&request(&[b"HGETALL", key]));
    expect_fields(
        connection,
        format!("*{}\r\n", 2 * fields.len()).as_bytes(),
        fields,
    );
}

pub fn expect_fields(
    connection: &mut Connection,
    start: &[u8],
    fields: &[(impl AsRef<[u8]>, impl AsRef<[u8]>)],
) {
    connection.expect_reply(start);
    let mut expected: Vec<_> = fields
        .iter()
        .map(|(field, value)| (bulk(field.as_ref()), bulk(value.as_ref())))
        .collect();
    let mut in_order = Vec::new();
    for (field, value) in &expected {
        in_order.extend_from_slice(field);
        in_order.extend_from_slice(value);
    }
    let reply = connection.receive_exactly(in_order.len());
    if reply == in_order {
        return;
    }
    let mut rest = reply.as_slice();
    let mut received: Vec<_> = fields
        .iter()
        .map(|_| (next_bulk(&mut rest), next_bulk(&mut rest)))
        .collect();
    expected.sort();
    received.sort();
    for (expected, received) in expected.iter().zip(received) {
        assert!(
            expected.0 == received.0 && expected.1 == received.1,
            "expected the field \"{}\", received \"{}\", or another value of it",
            expected.0.escape_ascii(),
            received.0.escape_ascii()
        );
    }
}

fn next_bulk<'a>(rest: &mut &'a [u8]) -> &'a [u8] {
    let line = rest.iter().position(|byte| *byte == b'\n').unwrap() + 1;
    let length: usize = str::from_utf8(&rest[1..line - 2]).unwrap().parse().unwrap();
    let (bulk, after) = rest.split_at(line + length + 2);
    *rest = after;
    bulk
}
