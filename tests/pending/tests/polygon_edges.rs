use support::{expect_members, on_connection, request, run};

const LONGITUDES: [&str; 6] = ["-170", "-95", "-30", "30", "95", "170"];
const LATITUDES: [&str; 6] = ["-84", "-75", "-40", "40", "75", "84"];
const EAST: [&str; 3] = ["30", "95", "170"];

fn check(longitudes: &[&str], corners: &str, found: &str) {
    on_connection(|connection| {
        let key = format!("places:{corners}").replace(' ', ":");
        for longitude in longitudes {
            for latitude in LATITUDES {
                let place = format!("{longitude} {latitude} {longitude}:{latitude}");
                run(connection, &format!("GEOADD {key} {place}"), b":1\r\n");
            }
        }
        let count = corners.split(' ').count() / 2;
        let line = format!("GEOSEARCH {key} BYPOLYGON {count} {corners}");
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        connection.send(&request(&words));
        let found: Vec<_> = found.split(' ').collect();
        let start = format!("*{}\r\n", found.len());
        expect_members(connection, start.as_bytes(), &found);
    });
}

#[test]
fn a_wide_polygon_that_starts_at_the_date_line_holds_its_west() {
    let north = "-170:75 -95:75 -30:75 30:75 95:75 170:75 -170:84 -95:84 -30:84 30:84 95:84 170:84";
    let corners = "-180 60 179.9 60 179.9 85 -180 85";
    check(&LONGITUDES, corners, north);
    let south = north.replace(":", ":-");
    let corners = "-180 -60 179.9 -60 179.9 -85 -180 -85";
    check(&LONGITUDES, corners, &south);
}

#[test]
fn a_wide_polygon_that_ends_at_the_date_line_holds_its_east() {
    let found = "-95:75 -30:75 30:75 95:75 170:75 -95:84 -30:84 30:84 95:84 170:84";
    check(&LONGITUDES, "-100 60 180 60 180 85 -100 85", found);
    let found = "30:75 95:75 170:75 30:84 95:84 170:84";
    check(&EAST, "-180 60 180 60 180 85 -180 85", found);
}

#[test]
fn a_polygon_up_to_the_edge_of_the_map_holds_its_north() {
    let corners = "-180 -60 -40 85.05112878 120 -85.05112878";
    check(
        &LONGITUDES,
        corners,
        "-95:-40 -30:-40 30:-40 -30:40 30:-75 95:-75",
    );
}
