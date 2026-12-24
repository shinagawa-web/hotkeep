use crate::Connection;

pub const OK: &[u8] = b"+OK\r\n";
pub const MISSING: &[u8] = b"$-1\r\n";

pub fn bulk(bytes: &[u8]) -> Vec<u8> {
    let length = format!("${}\r\n", bytes.len());
    [length.as_bytes(), bytes, b"\r\n"].concat()
}

pub fn request(arguments: &[&[u8]]) -> Vec<u8> {
    let mut request = format!("*{}\r\n", arguments.len()).into_bytes();
    for argument in arguments {
        request.extend(bulk(argument));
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
