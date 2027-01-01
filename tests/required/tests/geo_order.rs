use support::{array, exchange, on_connection, request};

const PLACES: &str = "-165 -70 a1 -162 -42 a2 -159 -14 a3 -156 14 a4 -153 42 a5 -150 70 a6 \
    -120 -68 b1 -117 -40 b2 -114 -12 b3 -111 16 b4 -108 44 b5 -105 72 b6 \
    -75 -66 c1 -72 -38 c2 -69 -10 c3 -66 18 c4 -63 46 c5 -60 74 c6 \
    -30 -70 d1 -27 -42 d2 -24 -14 d3 -21 14 d4 -18 42 d5 -15 70 d6 \
    15 -68 e1 18 -40 e2 21 -12 e3 24 16 e4 27 44 e5 30 72 e6 \
    60 -66 f1 63 -38 f2 66 -10 f3 69 18 f4 72 46 f5 75 74 f6 \
    105 -70 g1 108 -42 g2 111 -14 g3 114 14 g4 117 42 g5 120 70 g6 \
    150 -68 h1 153 -40 h2 156 -12 h3 159 16 h4 162 44 h5 165 72 h6";

fn words(line: &str) -> Vec<&[u8]> {
    line.split_whitespace().map(str::as_bytes).collect()
}

fn expect_order(cases: &[(&str, &str)]) {
    on_connection(|connection| {
        let add = format!("GEOADD geo:order {PLACES}");
        connection.send(&request(&words(&add)));
        connection.receive_exactly(1);
        while connection.receive_exactly(1) != b"\n" {}
        for (line, names) in cases {
            exchange(connection, &request(&words(line)), &array(&words(names)));
        }
    });
}

#[test]
fn a_large_circle_gives_the_cell_of_the_centre_and_then_its_neighbours() {
    expect_order(&[
        (
            "GEOSEARCH geo:order FROMLONLAT 100 -10 BYRADIUS 5000 km",
            "f2 f3 g2 g3 f4 g4",
        ),
        (
            "GEOSEARCH geo:order FROMLONLAT 70 -20 BYRADIUS 5000 km",
            "f2 f3 f4 g2 g3",
        ),
        ("GEORADIUS geo:order 100 0 4000 km", "f4 g4 f3 g3"),
        ("GEORADIUS geo:order 90 10 5000 km", "f4 f5 g4 g5 f3 g3"),
    ]);
}

#[test]
fn a_large_box_gives_the_cell_of_the_centre_and_then_its_neighbours() {
    expect_order(&[
        (
            "GEOSEARCH geo:order FROMLONLAT 100 -20 BYBOX 9000 5000 km",
            "f2 f3 g2 g3 h2",
        ),
        (
            "GEOSEARCH geo:order FROMLONLAT 100 -20 BYBOX 4000 12000 km",
            "f1 g1 g2 g3 g4",
        ),
        (
            "GEOSEARCH geo:order FROMLONLAT -50 -20 BYBOX 7000 11000 km",
            "b1 c1 c2 c3 d2 d3 c4 d4 e1",
        ),
    ]);
}

#[test]
fn a_polygon_with_its_centre_past_the_edge_takes_the_middle_of_its_bounds() {
    expect_order(&[
        (
            "GEOSEARCH geo:order BYPOLYGON 3 -110 -80 -50 -10 120 -10",
            "e2 e3 f3 c1 c2 d2 d3",
        ),
        (
            "GEOSEARCH geo:order BYPOLYGON 3 130 -60 -110 70 -10 -60",
            "e2 e3 f2 c4 d4 d3",
        ),
        (
            "GEOSEARCH geo:order BYPOLYGON 3 120 80 20 -10 -150 20",
            "b4 c4 d4 d5 e4 e5 f5",
        ),
    ]);
}

#[test]
fn any_takes_the_first_members_in_this_order() {
    expect_order(&[
        (
            "GEOSEARCH geo:order FROMLONLAT 100 -20 BYBOX 9000 5000 km COUNT 3 ANY",
            "f2 f3 g2",
        ),
        ("GEORADIUS geo:order 100 0 4000 km COUNT 3 ANY", "f4 g4 f3"),
    ]);
}

#[test]
fn a_store_keeps_the_first_members_in_this_order() {
    on_connection(|connection| {
        let add = format!("GEOADD geo:stored:from {PLACES}");
        exchange(connection, &request(&words(&add)), b":48\r\n");
        let store = "GEOSEARCHSTORE geo:stored geo:stored:from FROMLONLAT 100 -20 \
            BYBOX 4000 12000 km COUNT 3 ANY";
        exchange(connection, &request(&words(store)), b":3\r\n");
        let members = array(&words("f1 g1 g2"));
        exchange(
            connection,
            &request(&words("ZRANGE geo:stored 0 -1")),
            &members,
        );
    });
}
