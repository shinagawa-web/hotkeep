use support::{Connection, OK, exchange, expect_list, on_connection, request};

fn dump(connection: &mut Connection, key: &str) -> Vec<u8> {
    connection.send(&request(&[b"DUMP", key.as_bytes()]));
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&length).unwrap().trim_end();
    let length: usize = length.strip_prefix('$').unwrap().parse().unwrap();
    let mut dumped = connection.receive_exactly(length + 2);
    dumped.truncate(length);
    dumped
}

#[test]
fn lists_of_each_kind_and_size_are_restored() {
    on_connection(|connection| {
        for count in [1, 5, 100, 1000_i64] {
            let texts = (0..count).map(|number| format!("text{number}"));
            let numbers = (0..count).map(|number| format!("{}", (number - 2) * 40_000_000));
            let mixed = (0..count).map(|number| ["a", "7", "007"][number as usize % 3].into());
            let long = (0..count.min(5)).map(|number| format!("{number}").repeat(20_000));
            let lists: [Vec<String>; 4] = [
                texts.collect(),
                numbers.collect(),
                mixed.collect(),
                long.collect(),
            ];
            for (kind, values) in lists.iter().enumerate() {
                let (key, copy) = (format!("{kind}:{count}"), format!("{kind}:{count}:copy"));
                let values: Vec<_> = values
                    .iter()
                    .map(|value| value.as_bytes().to_vec())
                    .collect();
                let mut words = vec![&b"RPUSH"[..], key.as_bytes()];
                words.extend(values.iter().map(Vec::as_slice));
                let reply = format!(":{}\r\n", values.len());
                exchange(connection, &request(&words), reply.as_bytes());
                let dumped = dump(connection, &key);
                let words = [b"RESTORE", copy.as_bytes(), b"0", &dumped];
                exchange(connection, &request(&words), OK);
                expect_list(connection, copy.as_bytes(), &values);
            }
        }
    });
}
