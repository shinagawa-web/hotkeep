use support::{MISSING, OK, bulk, check, on_connection, run};

const BOUNDS: &[u8] = b"-ERR LBOUND can't be greater than UBOUND\r\n";

#[test]
fn incrbyfloat_and_the_same_below_zero() {
    let sum = bulk(b"0.02439024390243902");
    check(&[
        ("INCRBYFLOAT sum 0.024390243902439025", &sum),
        ("INCRBYFLOAT sum -0.024390243902439025", b"$1\r\n0\r\n"),
        ("GET sum", b"$1\r\n0\r\n"),
    ]);
}

#[test]
fn hincrbyfloat_and_the_same_below_zero() {
    let sum = bulk(b"0.02439024390243902");
    check(&[
        ("HINCRBYFLOAT hash field 0.024390243902439025", &sum),
        (
            "HINCRBYFLOAT hash field -0.024390243902439025",
            b"$1\r\n0\r\n",
        ),
        ("HGET hash field", b"$1\r\n0\r\n"),
    ]);
}

fn check_bound(key: &str, bound: &str) {
    on_connection(|connection| {
        let line = format!("INCREX {key} BYFLOAT 1 {bound}");
        run(connection, &line, BOUNDS);
        run(connection, &format!("GET {key}"), MISSING);
        run(connection, &format!("SET {key} 5"), OK);
        run(connection, &line, BOUNDS);
        run(connection, &format!("GET {key}"), b"$1\r\n5\r\n");
    });
}

#[test]
fn increx_with_an_upper_bound_of_minus_infinity() {
    check_bound("upper", "UBOUND -inf");
}

#[test]
fn increx_with_a_lower_bound_of_infinity() {
    check_bound("lower", "LBOUND inf");
}
