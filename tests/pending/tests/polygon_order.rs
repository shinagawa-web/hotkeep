use support::{Connection, on_connection, run};

const CASES: [[&str; 3]; 5] = [
    [
        "0.304 40.802 0.191 40.964 0.117 40.081 0.573 40.777 0.711 40.406 0.714 40.204 0.328 40.289 0.226 40.043 0.214 40.542 0.608 40.335 0.611 40.331 0.809 40.013",
        "0.772 40.9 0.579 40.637 0.982 40.145 0.095 40.507",
        "p8 p3 p10 p9 p4",
    ],
    [
        "22.0 -10.6 18.0 3.6 -10.3 23.0 -1.4 -6.9 24.9 29.4 -3.4 28.7 -14.6 19.6 9.2 -7.8 -0.1 -4.0 13.7 1.1 1.4 13.3 -2.6 -15.9",
        "4.7 23.3 -8.0 -6.5 25.7 -11.9 28.0 -4.8",
        "p7 p0 p9 p1 p10 p3 p8",
    ],
    [
        "-42.5 77.8 -23.8 72.7 -37.2 74.8 34.2 76.6 -1.5 71.5 -22.0 81.5 -50.9 78.4 35.4 76.6 -19.6 71.7 22.6 78.4 -40.2 73.3 37.6 68.8",
        "46.8 77.8 -35.5 82.9 -19.3 78.2 -3.7 70.2",
        "p4 p5 p9 p3 p7",
    ],
    [
        "151.269 -33.999 151.102 -33.777 151.348 -33.862 151.324 -33.926 151.161 -33.702 151.213 -33.729 151.331 -33.73 151.247 -33.875 151.115 -33.912 151.331 -33.879 151.254 -33.878 151.193 -33.708",
        "151.382 -33.982 151.393 -33.811 151.273 -33.872 151.221 -33.873",
        "p10 p7 p9 p2 p3",
    ],
    [
        "-87.7 30.1 -87.0 -29.0 138.4 -3.1 72.1 -25.6 -13.5 43.8 75.6 -20.9 62.9 7.9 -87.6 45.6 -119.2 -26.5 88.6 -8.6 138.2 -22.8 -57.3 68.0",
        "105.4 61.5 -137.4 67.6 111.9 -47.2 122.2 9.8",
        "p6 p3 p5 p9 p7 p4",
    ],
];

fn add(connection: &mut Connection, key: &str, places: &str) {
    let words: Vec<_> = places.split(' ').collect();
    for (number, place) in words.chunks(2).enumerate() {
        let line = format!("GEOADD {key} {} p{number}", place.join(" "));
        run(connection, &line, b":1\r\n");
    }
}

fn list(names: &str) -> String {
    let names: Vec<_> = names.split(' ').collect();
    let bulks = names
        .iter()
        .map(|name| format!("${}\r\n{name}\r\n", name.len()));
    format!("*{}\r\n{}", names.len(), bulks.collect::<String>())
}

#[test]
fn places_come_in_the_order_of_the_cells_around_the_center() {
    on_connection(|connection| {
        for (number, [places, corners, found]) in CASES.iter().enumerate() {
            let key = format!("places:{number}");
            add(connection, &key, places);
            let count = corners.split(' ').count() / 2;
            let line = format!("GEOSEARCH {key} BYPOLYGON {count} {corners}");
            run(connection, &line, list(found).as_bytes());
        }
    });
}
