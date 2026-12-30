use support::{Connection, MISSING, OK, array, bulk, key, on_connection, request};

const NAME: &str = "piped";
const KEYS: usize = 40_000;
const TOGETHER: usize = 200;
const STEP: usize = 7919;
const BATCH: usize = 1000;
const TOO_MANY: &[u8] = b"-ERR Number of keys can't be greater than number of args\r\n";

fn load(connection: &mut Connection, script: &str) -> Vec<u8> {
    connection.send(&request(&[b"SCRIPT", b"LOAD", script.as_bytes()]));
    connection.receive_exactly(47)[5..45].to_vec()
}

fn exchange_together(
    connection: &mut Connection,
    exchanges: impl Fn(usize) -> Vec<(Vec<u8>, Vec<u8>)>,
) {
    let numbers = (0..TOGETHER).map(|number| number * STEP % (2 * KEYS));
    let (requests, replies): (Vec<_>, Vec<_>) = numbers.flat_map(exchanges).unzip();
    connection.send(&requests.concat());
    connection.expect_reply(&replies.concat());
}

fn set_batch(connection: &mut Connection, start: usize) {
    let keys = (start..start + BATCH).map(|number| key(NAME, number));
    let requests: Vec<_> = keys.map(|key| request(&[b"SET", &key, &key])).collect();
    connection.send(&requests.concat());
    connection.expect_reply(&OK.repeat(BATCH));
}

fn stored(number: usize) -> Vec<u8> {
    match number < KEYS {
        true => bulk(&key(NAME, number)),
        false => MISSING.to_vec(),
    }
}

#[test]
fn scripts_sent_together_use_their_own_keys_among_many() {
    on_connection(|connection| {
        for start in (0..KEYS).step_by(BATCH) {
            set_batch(connection, start);
        }
        let read = load(connection, "return redis.call('GET', KEYS[1])");
        let write = load(connection, "return redis.call('SET', KEYS[1], ARGV[1])");
        for name in ["EVALSHA", "evalsha"] {
            exchange_together(connection, |number| {
                let key = key(NAME, number);
                vec![(
                    request(&[name.as_bytes(), &read, b"1", &key]),
                    stored(number),
                )]
            });
        }
        exchange_together(connection, |number| {
            let key = key(NAME, number);
            vec![
                (
                    request(&[b"EVALSHA", &write, b"1", &key, b"new"]),
                    OK.to_vec(),
                ),
                (request(&[b"EVALSHA", &read, b"1", &key]), bulk(b"new")),
                (request(&[b"GET", &key]), bulk(b"new")),
            ]
        });
    });
}

#[test]
fn scripts_sent_together_see_only_their_own_words() {
    on_connection(|connection| {
        let script = "local words = {#KEYS, #ARGV, KEYS[1], ARGV[1]} \
            KEYS[1], ARGV[1], ARGV[2] = 'other', 'other', 'other' \
            for place = 1, 4 do words[place] = tostring(words[place]) end return words";
        let hash = load(connection, script);
        let unknown = [b'\xff'; 40];
        let no_script = b"-NOSCRIPT No matching script.\r\n";
        exchange_together(connection, |number| {
            let key = key("words", number);
            vec![
                (
                    request(&[b"EVALSHA", &hash, b"1", &key, b"a", b"b"]),
                    array(&[b"1", b"2", &key[..], b"a"]),
                ),
                (
                    request(&[b"EVALSHA", &hash, b"0"]),
                    array(&["0", "0", "nil", "nil"]),
                ),
                (request(&[b"EVALSHA", &hash, b"1"]), TOO_MANY.to_vec()),
                (
                    request(&[b"EVALSHA", &unknown, b"1", &key]),
                    no_script.to_vec(),
                ),
            ]
        });
    });
}
