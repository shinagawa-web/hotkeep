use support::{Connection, OK, bulk, exchange, request, start_server};

const KEPT: usize = 500;

fn text(number: usize) -> String {
    format!("return {number}")
}

fn eval(connection: &mut Connection, name: &str, numbers: impl Iterator<Item = usize>) {
    let numbers: Vec<_> = numbers.collect();
    let requests = numbers
        .iter()
        .map(|number| request(&[name.as_bytes(), text(*number).as_bytes(), b"0"]));
    let replies = numbers.iter().map(|number| format!(":{number}\r\n"));
    let (requests, replies): (Vec<_>, String) = (requests.collect(), replies.collect());
    exchange(connection, &requests.concat(), replies.as_bytes());
}

fn find_hash(connection: &mut Connection, number: usize) -> String {
    let script = b"return redis.sha1hex(ARGV[1])";
    connection.send(&request(&[b"EVAL", script, b"0", text(number).as_bytes()]));
    let reply = connection.receive_exactly(47);
    str::from_utf8(&reply[5..45]).unwrap().into()
}

fn expect_known(connection: &mut Connection, hash: &str, is_known: bool) {
    let reply = format!("*1\r\n:{}\r\n", u8::from(is_known));
    let exists = request(&[b"SCRIPT", b"EXISTS", hash.as_bytes()]);
    exchange(connection, &exists, reply.as_bytes());
}

fn flush(connection: &mut Connection) {
    exchange(connection, &request(&[b"SCRIPT", b"FLUSH"]), OK);
}

#[test]
fn scripts_of_eval_that_were_not_used_for_long_are_forgotten() {
    let server = start_server();
    let connection = &mut server.connect("");
    for name in ["EVAL", "EVAL_RO"] {
        let [first, second, third] = [0, 1, 2].map(|number| find_hash(connection, number));
        flush(connection);
        eval(connection, name, 0..KEPT);
        expect_known(connection, &first, true);
        eval(connection, name, [1].into_iter());
        let call = request(&[b"EVALSHA", second.as_bytes(), b"0"]);
        exchange(connection, &call, b":1\r\n");
        let call = request(&[b"EVALSHA", third.as_bytes(), b"0"]);
        exchange(connection, &call, b":2\r\n");
        eval(connection, name, KEPT..KEPT + 10);
        expect_known(connection, &first, false);
        expect_known(connection, &second, true);
        expect_known(connection, &third, true);
        eval(connection, name, KEPT + 10..2 * KEPT + 10);
        expect_known(connection, &second, false);
        expect_known(connection, &third, false);
        eval(connection, name, [0].into_iter());
        expect_known(connection, &first, true);
    }
}

#[test]
fn loaded_scripts_stay() {
    let server = start_server();
    let connection = &mut server.connect("");
    let hashes = [0, 1, 2].map(|number| find_hash(connection, number));
    flush(connection);
    eval(connection, "EVAL", [1].into_iter());
    for (number, hash) in hashes.iter().enumerate() {
        let load = request(&[b"SCRIPT", b"LOAD", text(number).as_bytes()]);
        exchange(connection, &load, &bulk(hash.as_bytes()));
    }
    eval(connection, "EVAL", [2].into_iter());
    eval(connection, "EVAL", 3..KEPT + 10);
    for hash in &hashes {
        expect_known(connection, hash, true);
    }
    flush(connection);
    for hash in &hashes {
        expect_known(connection, hash, false);
    }
    eval(connection, "EVAL", 0..KEPT + 1);
    expect_known(connection, &hashes[0], false);
    expect_known(connection, &hashes[1], true);
}
