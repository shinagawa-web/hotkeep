use support::{Connection, array, request, start_server};

const WIDE: &str = "BYPOLYGON 4 -10 20 40 20 40 60 -10 60";
const NARROW: &str = "BYPOLYGON 3 9 29 31 29 21 51";

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn add_places(connection: &mut Connection) {
    let mut line = "GEOADD places".to_string();
    for number in 0..40 {
        let (longitude, latitude) = (number * 17 % 50 - 10, number * 23 % 40 + 20);
        line += &format!(" {longitude}.5 {latitude}.5 {number}");
    }
    send(connection, &line);
    connection.expect_reply(b":40\r\n");
}

fn expect_order(connection: &mut Connection, line: &str, names: &str) {
    let names: Vec<_> = names.split(' ').collect();
    send(connection, line);
    connection.expect_reply(&array(&names));
}

#[test]
fn a_polygon_starts_at_its_middle_cell() {
    let server = start_server();
    let connection = &mut server.connect("");
    add_places(connection);
    expect_order(
        connection,
        &format!("GEOSEARCH places {WIDE}"),
        "7 30 28 16 37 4 39 25 13 34 2 14 23 35 11 20 32 1 36 10 22 33 19 31 8 29 17 5 26 38 21 9 18 6 27 15 3 24 12",
    );
    expect_order(
        connection,
        &format!("GEOSEARCH places {NARROW}"),
        "37 25 34 11",
    );
}

#[test]
fn any_takes_the_first_of_a_polygon() {
    let server = start_server();
    let connection = &mut server.connect("");
    add_places(connection);
    expect_order(
        connection,
        &format!("GEOSEARCH places {WIDE} COUNT 5 ANY"),
        "7 30 28 16 37",
    );
    expect_order(
        connection,
        &format!("GEOSEARCH places {NARROW} COUNT 3 ANY"),
        "37 25 34",
    );
}

#[test]
fn circles_near_the_last_cell() {
    let server = start_server();
    let connection = &mut server.connect("");
    add_places(connection);
    expect_order(
        connection,
        "GEOSEARCH places FROMLONLAT 20 20 BYRADIUS 2500 km",
        "7 30 28 16 37 4 25 13 2 14 23 35 11 20 32 21",
    );
    expect_order(
        connection,
        "GEOSEARCH places FROMLONLAT 30 45 BYRADIUS 2700 km",
        "28 16 37 4 39 25 13 34 2 14 23 35 11 20 32 1 36 10 22 33 19 31 8 29 17 5 26 38 27 24",
    );
}

#[test]
fn boxes_of_a_large_size() {
    let server = start_server();
    let connection = &mut server.connect("");
    add_places(connection);
    expect_order(
        connection,
        "GEOSEARCH places FROMLONLAT 10 30 BYBOX 4500 3000 km",
        "7 30 28 16 37 4 39 25 13 34 2 14 23 11 20 32 0 21 9 18 6 27",
    );
    expect_order(
        connection,
        "GEOSEARCH places FROMLONLAT 45 60 BYBOX 3000 5000 km",
        "20 8 29 17 5 26 38",
    );
}

#[test]
fn any_stores_the_first_of_a_polygon() {
    let server = start_server();
    let connection = &mut server.connect("");
    add_places(connection);
    send(
        connection,
        &format!("GEOSEARCHSTORE target places {NARROW} COUNT 1 ANY"),
    );
    connection.expect_reply(b":1\r\n");
    expect_order(connection, "ZRANGE target 0 -1", "37");
}
