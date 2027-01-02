use support::{Connection, bulk, exchange, on_connection, run, set};

const OK: &[u8] = b"+OK\r\n";
const ONE: &[u8] = b":1\r\n";
const REGISTERS: usize = 16384;
const SPARSE: &[u8] = b"HYLL\x01\0\0\0\0\0\0\0\0\0\0\x80";

type Ranks = Vec<u8>;

fn ranks(factor: usize, most: usize) -> Ranks {
    let numbers = (0..REGISTERS).map(|place| (place * factor) >> 3);
    numbers.map(|number| (number % (most + 1)) as u8).collect()
}

fn dense(ranks: &[u8]) -> Vec<u8> {
    let mut text = b"HYLL\0\0\0\0\0\0\0\0\0\0\0\x80".to_vec();
    for group in ranks.chunks(4) {
        let places = (0..4).map(|place| u32::from(group[place]) << (6 * place));
        text.extend(&places.sum::<u32>().to_le_bytes()[..3]);
    }
    text
}

fn marked(ranks: &[u8]) -> Vec<u8> {
    let mut text = dense(ranks);
    text[5..9].copy_from_slice(b"\x01\x02\x03\x09");
    text
}

fn sparse() -> (Ranks, Vec<u8>) {
    let runs = b"\x01\xff\x40\x63\x84\x7f\x94";
    let mut ranks = vec![0; REGISTERS];
    ranks[2..6].fill(32);
    ranks[106] = 2;
    (ranks, [SPARSE, runs].concat())
}

fn highest(all: &[Ranks]) -> Ranks {
    let places = 0..REGISTERS;
    places
        .map(|place| all.iter().map(|ranks| ranks[place]).max().unwrap_or(0))
        .collect()
}

fn expect_value(connection: &mut Connection, key: &str, value: &[u8]) {
    exchange(
        connection,
        format!("GET {key}\r\n").as_bytes(),
        &bulk(value),
    );
}

fn set_all(connection: &mut Connection, start: &str) -> [Ranks; 4] {
    let (few, text) = sparse();
    set(connection, format!("{start}:few").as_bytes(), &text);
    let all = [ranks(11, 50), ranks(29, 63), ranks(101, 13)];
    for (name, ranks) in ["a", "b", "c"].iter().zip(&all) {
        let key = format!("{start}:{name}");
        set(connection, key.as_bytes(), &dense(ranks));
    }
    let [a, b, c] = all;
    [a, b, c, few]
}

#[test]
fn dense_values_are_merged_into_a_new_key() {
    on_connection(|connection| {
        let [a, b, c, few] = set_all(connection, "m");
        run(connection, "PFMERGE m:new m:few m:a m:b m:c m:none", OK);
        expect_value(connection, "m:new", &dense(&highest(&[a, b, c, few])));
    });
}

#[test]
fn a_dense_target_takes_the_others_and_keeps_its_expiry() {
    on_connection(|connection| {
        let [a, b, c, few] = set_all(connection, "t");
        let mut kept = marked(&c);
        kept[15] = 0;
        set(connection, b"t:c", &kept);
        run(connection, "EXPIREAT t:c 9999999999", ONE);
        run(connection, "PFMERGE t:c t:c t:none", OK);
        expect_value(connection, "t:c", &marked(&c));
        run(connection, "PFMERGE t:c t:a t:c", OK);
        let merged = highest(&[a, c]);
        expect_value(connection, "t:c", &marked(&merged));
        run(connection, "PFMERGE t:c t:few t:b", OK);
        expect_value(connection, "t:c", &marked(&highest(&[merged, b, few])));
        run(connection, "EXPIRETIME t:c", b":9999999999\r\n");
    });
}

#[test]
fn a_dense_target_with_few_runs_stays_dense() {
    on_connection(|connection| {
        let same = [SPARSE, &[0x87; REGISTERS / 4]].concat();
        let mut last = vec![0; REGISTERS];
        last[REGISTERS - 1] = 1;
        set(connection, b"m:last", &dense(&last));
        run(connection, "PFMERGE m:last", OK);
        expect_value(connection, "m:last", &dense(&last));
        set(connection, b"m:same", &same);
        run(connection, "PFMERGE m:last m:same", OK);
        expect_value(connection, "m:last", &dense(&vec![2; REGISTERS]));
        set(connection, b"m:high", &dense(&vec![33; REGISTERS]));
        run(connection, "PFMERGE m:high", OK);
        expect_value(connection, "m:high", &dense(&vec![33; REGISTERS]));
    });
}

#[test]
fn a_count_of_many_dense_values_is_the_count_of_the_merged_one() {
    on_connection(|connection| {
        set_all(connection, "n");
        run(connection, "PFCOUNT n:c n:a", b":1392145\r\n");
        run(connection, "PFCOUNT n:few n:a n:b n:c", b":18220661\r\n");
        run(connection, "PFCOUNT n:few n:none n:few", b":5\r\n");
    });
}

#[test]
fn sparse_values_are_merged_into_a_short_new_key() {
    on_connection(|connection| {
        let (_, text) = sparse();
        set(connection, b"s:few", &text);
        run(connection, "PFMERGE s:new s:few s:none", OK);
        expect_value(connection, "s:new", &text);
    });
}
