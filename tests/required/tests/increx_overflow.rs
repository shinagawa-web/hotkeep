use support::{OK, bulk, on_connection, run};

const LARGEST: &str = "9223372036854775807";
const SMALLEST: &str = "-9223372036854775808";
const ALMOST_SMALLEST: &str = "-9223372036854775807";

#[test]
fn a_change_beyond_64_bits_is_refused() {
    on_connection(|connection| {
        for (start, options) in [
            (ALMOST_SMALLEST, "LBOUND 5"),
            (ALMOST_SMALLEST, "LBOUND 1"),
            (SMALLEST, "LBOUND 0"),
            (LARGEST, "BYINT -5 UBOUND -9223372036854775808"),
            (LARGEST, "UBOUND -2"),
        ] {
            println!("{start} {options}");
            run(connection, &format!("SET far {start}"), OK);
            let line = format!("INCREX far {options} SATURATE");
            let refused = b"-ERR applied increment would overflow\r\n";
            run(connection, &line, refused);
            run(connection, "GET far", &bulk(start.as_bytes()));
        }
    });
}

#[test]
fn the_largest_changes_are_made() {
    on_connection(|connection| {
        for (start, options, value, change) in [
            (ALMOST_SMALLEST, "LBOUND 0", "0", LARGEST),
            (LARGEST, "UBOUND -1", "-1", SMALLEST),
        ] {
            println!("{start} {options}");
            run(connection, &format!("SET edge {start}"), OK);
            let line = format!("INCREX edge {options} SATURATE");
            let reply = format!("*2\r\n:{value}\r\n:{change}\r\n");
            run(connection, &line, reply.as_bytes());
            run(connection, "GET edge", &bulk(value.as_bytes()));
        }
    });
}
