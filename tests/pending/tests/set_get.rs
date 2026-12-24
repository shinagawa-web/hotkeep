use support::{Connection, connect};

const OK: &[u8] = b"+OK\r\n";
const MISSING: &[u8] = b"$-1\r\n";

fn bulk(bytes: &[u8]) -> Vec<u8> {
    let length = format!("${}\r\n", bytes.len());
    [length.as_bytes(), bytes, b"\r\n"].concat()
}

fn request(arguments: &[&[u8]]) -> Vec<u8> {
    let mut request = format!("*{}\r\n", arguments.len()).into_bytes();
    for argument in arguments {
        request.extend(bulk(argument));
    }
    request
}

fn exchange(connection: &mut Connection, request: &[u8], reply: &[u8]) {
    connection.send(request);
    connection.expect_reply(reply);
    connection.expect_nothing_more();
}

fn set(connection: &mut Connection, key: &[u8], value: &[u8]) {
    exchange(connection, &request(&[b"SET", key, value]), OK);
}

fn get(connection: &mut Connection, key: &[u8], reply: &[u8]) {
    exchange(connection, &request(&[b"GET", key]), reply);
}

fn check_round_trip(key: &[u8], value: &[u8]) {
    let mut connection = connect();
    set(&mut connection, key, value);
    get(&mut connection, key, &bulk(value));
}

fn check_overwrite(key: &[u8], first: &[u8], second: &[u8]) {
    let mut connection = connect();
    set(&mut connection, key, first);
    get(&mut connection, key, &bulk(first));
    set(&mut connection, key, second);
    get(&mut connection, key, &bulk(second));
}

#[test]
fn set_then_get() {
    let mut connection = connect();
    exchange(
        &mut connection,
        b"*3\r\n$3\r\nSET\r\n$5\r\nplain\r\n$5\r\nvalue\r\n",
        b"+OK\r\n",
    );
    exchange(
        &mut connection,
        b"*2\r\n$3\r\nGET\r\n$5\r\nplain\r\n",
        b"$5\r\nvalue\r\n",
    );
}

#[test]
fn overwrite_with_another_value() {
    check_overwrite(b"overwrite-another", b"first", b"other");
}

#[test]
fn overwrite_with_shorter_value() {
    check_overwrite(b"overwrite-shorter", b"first", b"no");
}

#[test]
fn overwrite_with_longer_value() {
    check_overwrite(b"overwrite-longer", b"first", b"much longer value");
}

#[test]
fn missing_key() {
    get(&mut connect(), b"never-set", b"$-1\r\n");
}

#[test]
fn empty_value() {
    let mut connection = connect();
    get(&mut connection, b"empty-value", MISSING);
    set(&mut connection, b"empty-value", b"");
    get(&mut connection, b"empty-value", b"$0\r\n\r\n");
}

#[test]
fn empty_key() {
    check_round_trip(b"", b"value of the empty key");
}

#[test]
fn value_with_line_break() {
    check_round_trip(b"value-line-break", b"a\r\nb");
}

#[test]
fn value_with_zero_byte() {
    check_round_trip(b"value-zero-byte", b"a\0b");
}

#[test]
fn value_not_utf8() {
    check_round_trip(b"value-not-utf8", b"\xff\xfe\x80");
}

#[test]
fn value_with_every_byte() {
    let value: Vec<u8> = (0..=255).collect();
    check_round_trip(b"value-every-byte", &value);
}

#[test]
fn value_like_simple_reply() {
    check_round_trip(b"value-like-ok", b"+OK\r\n");
}

#[test]
fn value_like_missing_reply() {
    check_round_trip(b"value-like-missing", b"$-1\r\n");
}

#[test]
fn value_like_request() {
    check_round_trip(b"value-like-request", b"*1\r\n$4\r\nPING\r\n");
}

#[test]
fn keys_that_differ_in_case() {
    let mut connection = connect();
    set(&mut connection, b"case", b"lower");
    set(&mut connection, b"CASE", b"upper");
    get(&mut connection, b"case", b"$5\r\nlower\r\n");
    get(&mut connection, b"CASE", b"$5\r\nupper\r\n");
    get(&mut connection, b"Case", MISSING);
}

#[test]
fn keys_that_differ_after_zero_byte() {
    let mut connection = connect();
    set(&mut connection, b"zero", b"none");
    set(&mut connection, b"zero\0a", b"a");
    set(&mut connection, b"zero\0b", b"b");
    get(&mut connection, b"zero", b"$4\r\nnone\r\n");
    get(&mut connection, b"zero\0a", b"$1\r\na\r\n");
    get(&mut connection, b"zero\0b", b"$1\r\nb\r\n");
    get(&mut connection, b"zero\0c", MISSING);
}

#[test]
fn keys_that_differ_after_line_break() {
    let mut connection = connect();
    set(&mut connection, b"line", b"none");
    set(&mut connection, b"line\r\na", b"a");
    set(&mut connection, b"line\r\nb", b"b");
    get(&mut connection, b"line", b"$4\r\nnone\r\n");
    get(&mut connection, b"line\r\na", b"$1\r\na\r\n");
    get(&mut connection, b"line\r\nb", b"$1\r\nb\r\n");
    get(&mut connection, b"line\r\nc", MISSING);
}

#[test]
fn keys_that_differ_in_bytes_not_utf8() {
    let mut connection = connect();
    set(&mut connection, b"utf8\xef\xbf\xbd", b"replacement");
    set(&mut connection, b"utf8\xff", b"ff");
    set(&mut connection, b"utf8\xfe", b"fe");
    get(
        &mut connection,
        b"utf8\xef\xbf\xbd",
        b"$11\r\nreplacement\r\n",
    );
    get(&mut connection, b"utf8\xff", b"$2\r\nff\r\n");
    get(&mut connection, b"utf8\xfe", b"$2\r\nfe\r\n");
    get(&mut connection, b"utf8\xfd", MISSING);
}

#[test]
fn value_on_another_connection() {
    let mut first = connect();
    let mut second = connect();
    set(&mut first, b"shared", b"value");
    get(&mut second, b"shared", b"$5\r\nvalue\r\n");
    drop(first);
    get(&mut second, b"shared", b"$5\r\nvalue\r\n");
    get(&mut connect(), b"shared", b"$5\r\nvalue\r\n");
}

#[test]
fn lower_case() {
    let mut connection = connect();
    exchange(
        &mut connection,
        &request(&[b"set", b"lower-case", b"value"]),
        OK,
    );
    exchange(
        &mut connection,
        &request(&[b"get", b"lower-case"]),
        b"$5\r\nvalue\r\n",
    );
}

#[test]
fn mixed_case() {
    let mut connection = connect();
    exchange(
        &mut connection,
        &request(&[b"SeT", b"mixed-case", b"value"]),
        OK,
    );
    exchange(
        &mut connection,
        &request(&[b"gEt", b"mixed-case"]),
        b"$5\r\nvalue\r\n",
    );
}

#[test]
fn inline() {
    let mut connection = connect();
    exchange(&mut connection, b"GET inline\r\n", MISSING);
    exchange(&mut connection, b"SET inline value\r\n", OK);
    exchange(&mut connection, b"GET inline\r\n", b"$5\r\nvalue\r\n");
}

#[test]
fn inline_lower_case() {
    let mut connection = connect();
    exchange(&mut connection, b"set inline-lower value\r\n", OK);
    exchange(&mut connection, b"get inline-lower\r\n", b"$5\r\nvalue\r\n");
}

#[test]
fn inline_mixed_case() {
    let mut connection = connect();
    exchange(&mut connection, b"SeT inline-mixed value\r\n", OK);
    exchange(&mut connection, b"gEt inline-mixed\r\n", b"$5\r\nvalue\r\n");
}
