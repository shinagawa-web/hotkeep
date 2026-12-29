use support::{Connection, on_connection, request};

fn add(connection: &mut Connection, places: &str) {
    let words: Vec<_> = places.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    connection.expect_reply(b":3\r\n");
}

fn expect_found(connection: &mut Connection, line: &str, name: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    connection.expect_reply(format!("*1\r\n${}\r\n{name}\r\n", name.len()).as_bytes());
}

#[test]
fn a_radius_of_zero_finds_a_member_on_the_date_line() {
    on_connection(|connection| {
        add(
            connection,
            "GEOADD zero 180 0 middle 180 60 north 180 -40 south",
        );
        for name in ["middle", "north", "south"] {
            let line = format!("GEOSEARCH zero FROMMEMBER {name} BYRADIUS 0 m");
            expect_found(connection, &line, name);
        }
    });
}

#[test]
fn a_box_of_no_size_finds_a_member_on_the_date_line() {
    on_connection(|connection| {
        add(
            connection,
            "GEOADD box 180 0 middle 180 60 north 180 -40 south",
        );
        for name in ["middle", "north", "south"] {
            let line = format!("GEOSEARCH box FROMMEMBER {name} BYBOX 0 0 m");
            expect_found(connection, &line, name);
        }
    });
}
