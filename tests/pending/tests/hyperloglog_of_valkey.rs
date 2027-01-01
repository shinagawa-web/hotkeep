use support::{Connection, bulk, exchange, on_connection, request, run, set};

const OK: &[u8] = b"+OK\r\n";
const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const NOT_VALID: &[u8] = b"-WRONGTYPE Key is not a valid HyperLogLog string value.\r\n";
const DAMAGED: &[u8] = b"-INVALIDOBJ Corrupted HLL object detected\r\n";
const EMPTY: &[u8] = b"HYLL\x01\0\0\0\0\0\0\0\0\0\0\x80\x7f\xff";
const WITH_A: &[u8] = b"HYLL\x01\0\0\0\0\0\0\0\0\0\0\x80q\xa6\x84NW";

fn sparse(runs: &[u8]) -> Vec<u8> {
    [&EMPTY[..16], runs].concat()
}

fn dense(ranks: impl Fn(usize) -> u8) -> Vec<u8> {
    let mut text = b"HYLL\0\0\0\0\0\0\0\0\0\0\0\x80".to_vec();
    for first in (0..16384).step_by(4) {
        let places = (0..4).map(|place| u32::from(ranks(first + place)) << (6 * place));
        text.extend(&places.sum::<u32>().to_le_bytes()[..3]);
    }
    text
}

fn add_many(connection: &mut Connection, key: &str, count: usize) {
    let elements: Vec<_> = (0..count)
        .map(|number| format!("element-{number}"))
        .collect();
    let mut words = vec![b"PFADD".as_slice(), key.as_bytes()];
    words.extend(elements.iter().map(String::as_bytes));
    exchange(connection, &request(&words), ONE);
}

#[test]
fn a_sparse_value_is_counted_and_takes_elements() {
    on_connection(|connection| {
        set(connection, b"sparse", WITH_A);
        run(connection, "PFCOUNT sparse", ONE);
        run(connection, "PFADD sparse", ZERO);
        run(connection, "PFADD sparse a", ZERO);
        let counted = [&WITH_A[..8], b"\x01\0\0\0\0\0\0\0", &WITH_A[16..]].concat();
        exchange(connection, b"GET sparse\r\n", &bulk(&counted));
        run(
            connection,
            "PFADD sparse b elements an-element-of-more-than-8-bytes",
            ONE,
        );
        run(connection, "PFCOUNT sparse", b":4\r\n");
        set(connection, b"runs", &sparse(b"\x83\x80\x04\x7f\xf5"));
        run(connection, "PFCOUNT runs", b":5\r\n");
    });
}

#[test]
fn a_dense_value_is_counted_and_takes_elements() {
    on_connection(|connection| {
        set(
            connection,
            b"dense",
            &dense(|place| u8::from(place == 12711) * 2),
        );
        run(connection, "PFCOUNT dense", ONE);
        run(connection, "PFADD dense a", ZERO);
        run(connection, "PFADD dense b", ONE);
        run(connection, "PFCOUNT dense", b":2\r\n");
        set(connection, b"full", &dense(|place| (place % 7) as u8));
        run(connection, "PFCOUNT full", b":38778\r\n");
    });
}

#[test]
fn a_sparse_value_grows_into_a_dense_one() {
    on_connection(|connection| {
        set(connection, b"grows", EMPTY);
        add_many(connection, "grows", 5000);
        run(connection, "PFCOUNT grows", b":4972\r\n");
        run(connection, "STRLEN grows", b":12304\r\n");
    });
}

#[test]
fn values_are_merged() {
    on_connection(|connection| {
        set(connection, b"merge-a", WITH_A);
        set(connection, b"merge-b", &dense(|place| u8::from(place < 2)));
        run(connection, "PFADD merge-none", ONE);
        run(connection, "PFCOUNT merge-a merge-b merge-none", b":3\r\n");
        run(connection, "PFMERGE merge-c merge-a merge-b merge-none", OK);
        run(connection, "PFCOUNT merge-c", b":3\r\n");
        run(connection, "PFADD merge-c a", ZERO);
        set(
            connection,
            b"merge-d",
            &dense(|place| u8::from(place == 9) * 40),
        );
        run(connection, "PFMERGE merge-c merge-d", OK);
        run(connection, "PFCOUNT merge-c", b":4\r\n");
    });
}

#[test]
fn a_kept_count_is_used_until_a_change() {
    on_connection(|connection| {
        let kept = [&WITH_A[..8], b"\x4d\0\0\0\0\0\0\0", &WITH_A[16..]].concat();
        set(connection, b"kept", &kept);
        run(connection, "PFCOUNT kept", b":77\r\n");
        run(connection, "PFCOUNT kept kept", ONE);
        run(connection, "PFADD kept b", ONE);
        run(connection, "PFCOUNT kept", b":2\r\n");
    });
}

#[test]
fn a_wrong_or_cut_value_gives_an_error() {
    on_connection(|connection| {
        set(connection, b"right", EMPTY);
        let other_kind = [b"HYLL\x02", &EMPTY[5..]].concat();
        let long = [dense(|_| 0), vec![0]].concat();
        let other = b"HLL:\0\0\x01".to_vec();
        for value in [EMPTY[..15].to_vec(), other_kind, long, other] {
            set(connection, b"wrong", &value);
            run(connection, "PFCOUNT right wrong", NOT_VALID);
            run(connection, "PFMERGE merged right wrong", NOT_VALID);
        }
        for value in [EMPTY[..15].to_vec(), dense(|_| 0)[..12303].to_vec()] {
            set(connection, b"wrong", &value);
            run(connection, "PFCOUNT wrong", NOT_VALID);
            run(connection, "PFADD wrong a", NOT_VALID);
        }
        for runs in [
            b"\x7f".as_slice(),
            b"",
            b"\x7f\xfe",
            b"\x7f\xff\0",
            b"\x7f\xff\x7f",
        ] {
            set(connection, b"wrong", &sparse(runs));
            run(connection, "PFCOUNT wrong", DAMAGED);
            run(connection, "PFCOUNT right wrong", DAMAGED);
            run(connection, "PFMERGE merged right wrong", DAMAGED);
            run(connection, "PFADD wrong", ZERO);
        }
        set(connection, b"wrong", &sparse(b"\x7f"));
        run(connection, "PFADD wrong a", DAMAGED);
    });
}
