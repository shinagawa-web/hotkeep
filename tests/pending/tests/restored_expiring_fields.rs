use support::{Connection, OK, array, bulk, exchange, hgetall, on_connection, request, run};

const BAD_DATA: &[u8] = b"-ERR Bad data format\r\n";
const HASH_OF_VALKEY: &[u8] = b"\x16\x02\x01a\xc0\x01\x00\x40\x94\x52\xa3\x03\x00\x00\
    \x01b\xc0\x02\xff\xff\xff\xff\xff\xff\xff\xff\x51\x00\xbe\x17\x52\xde\xb6\xfc\xc2\x47";
const EXPIRING_HASH: u8 = 22;
const FAR: i64 = 4000000000000;
const NONE: i64 = -1;
const POLYNOMIAL: u64 = 0xad93d23594c935a9;

fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |sum, byte| {
        (0..8).fold(sum ^ u64::from(*byte), |sum, _| {
            (sum >> 1) ^ ((sum & 1) * POLYNOMIAL.reverse_bits())
        })
    })
}

fn restore(connection: &mut Connection, key: &str, value: &[u8], reply: &[u8]) {
    let content = [value, b"\x51\x00"].concat();
    let sum = checksum(&content).to_le_bytes();
    let dumped = [&content[..], &sum].concat();
    let words = [b"RESTORE", key.as_bytes(), b"0", &dumped, b"REPLACE"];
    exchange(connection, &request(&words), reply);
}

fn hash(count: u8, fields: &[(&str, &str, i64)]) -> Vec<u8> {
    let fields = fields.iter().map(|(field, value, time)| {
        let texts = [field, value].map(|text| [&[text.len() as u8], text.as_bytes()].concat());
        [&texts.concat()[..], &time.to_le_bytes()].concat()
    });
    let fields: Vec<_> = fields.collect();
    [&[EXPIRING_HASH, count][..], &fields.concat()].concat()
}

#[test]
fn a_hash_with_expiring_fields_of_valkey_is_restored() {
    on_connection(|connection| {
        let words: [&[u8]; 4] = [b"RESTORE", b"timed", b"0", HASH_OF_VALKEY];
        exchange(connection, &request(&words), OK);
        hgetall(connection, b"timed", &[("a", "1"), ("b", "2")]);
        run(
            connection,
            "HPEXPIRETIME timed FIELDS 3 a b c",
            b"*3\r\n:4000000000000\r\n:-1\r\n:-2\r\n",
        );
        run(connection, "HPERSIST timed FIELDS 1 a", b"*1\r\n:1\r\n");
        run(connection, "HSET timed c 3", b":1\r\n");
        run(connection, "HLEN timed", b":3\r\n");
    });
}

#[test]
fn a_hash_with_many_expiring_fields_is_restored() {
    on_connection(|connection| {
        let names: Vec<_> = (0..200_i64).map(|number| number.to_string()).collect();
        let times = (0..).map(|number| if number % 2 == 0 { FAR + number } else { NONE });
        let fields = names.iter().zip(times);
        let fields: Vec<_> = fields.map(|(name, time)| (&**name, "x", time)).collect();
        let mut value = hash(0, &fields);
        value.splice(1..2, [0x40, 200]);
        restore(connection, "timed:many", &value, OK);
        run(connection, "HLEN timed:many", b":200\r\n");
        run(
            connection,
            "HPEXPIRETIME timed:many FIELDS 3 0 1 198",
            b"*3\r\n:4000000000000\r\n:-1\r\n:4000000000198\r\n",
        );
        run(connection, "HGET timed:many 199", &bulk(b"x"));
    });
}

#[test]
fn fields_whose_time_is_over_are_not_shown() {
    on_connection(|connection| {
        let value = hash(3, &[("a", "1", 5), ("b", "2", NONE), ("c", "3", 0)]);
        restore(connection, "timed:past", &value, OK);
        hgetall(connection, b"timed:past", &[("b", "2")]);
        run(
            connection,
            "HPEXPIRETIME timed:past FIELDS 3 a b c",
            b"*3\r\n:-2\r\n:-1\r\n:-2\r\n",
        );
        restore(
            connection,
            "timed:past",
            &hash(2, &[("a", "1", 5), ("b", "2", 0)]),
            OK,
        );
        run(connection, "HGETALL timed:past", &array(&[""; 0]));
    });
}

#[test]
fn a_hash_without_times_is_restored() {
    on_connection(|connection| {
        let value = hash(2, &[("a", "1", NONE), ("b", "2", NONE)]);
        restore(connection, "timed:none", &value, OK);
        hgetall(connection, b"timed:none", &[("a", "1"), ("b", "2")]);
        run(
            connection,
            "HTTL timed:none FIELDS 2 a b",
            b"*2\r\n:-1\r\n:-1\r\n",
        );
    });
}

#[test]
fn hashes_with_expiring_fields_that_are_wrong_are_refused() {
    on_connection(|connection| {
        let right = hash(2, &[("a", "1", FAR), ("b", "2", NONE)]);
        restore(connection, "timed:right", &right, OK);
        let mut wrong = vec![
            hash(0, &[]),
            hash(1, &[("a", "1", -2)]),
            hash(1, &[("a", "1", i64::MIN)]),
            hash(3, &[("a", "1", FAR), ("b", "2", NONE)]),
            hash(2, &[("a", "1", FAR), ("a", "2", NONE)]),
            hash(2, &[("a", "1", 5), ("a", "2", NONE)]),
            [&[EXPIRING_HASH, 0x81][..], &[0xff; 8], &right[2..]].concat(),
        ];
        // Valkey takes the version and the checksum for the second field when that is cut.
        wrong.extend((1..15).map(|length| right[..length].to_vec()));
        for value in wrong {
            restore(connection, "timed:wrong", &value, BAD_DATA);
        }
        run(connection, "EXISTS timed:wrong", b":0\r\n");
    });
}
