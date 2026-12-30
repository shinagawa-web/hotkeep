use support::{expect_list, key, on_connection, request, run};

const VALUES: usize = 1000;

#[test]
fn insert_after_the_last_value() {
    let mut values: Vec<_> = (0..VALUES).map(|number| key("value", number)).collect();
    let name = b"large-insert-last";
    on_connection(|connection| {
        let mut words = vec![&b"RPUSH"[..], name];
        words.extend(values.iter().map(|value| &value[..]));
        connection.send(&request(&words));
        connection.expect_reply(b":1000\r\n");
        let last = String::from_utf8(values[VALUES - 1].clone()).unwrap();
        let insert = format!("LINSERT large-insert-last AFTER {last} new");
        run(connection, &insert, b":1001\r\n");
        values.push(b"new".to_vec());
        expect_list(connection, name, &values);
    });
}

#[test]
fn long_values_in_the_middle() {
    let mut values: Vec<_> = (0..VALUES).map(|number| key("value", number)).collect();
    let name = b"large-long-values";
    on_connection(|connection| {
        let mut words = vec![&b"RPUSH"[..], name];
        words.extend(values.iter().map(|value| &value[..]));
        connection.send(&request(&words));
        connection.expect_reply(b":1000\r\n");
        for (place, size) in [(500, 5000), (501, 255), (502, 256), (500, 3), (0, 300)] {
            values[place] = vec![b'x'; size];
            let position = place.to_string();
            let words = [b"LSET", &name[..], position.as_bytes(), &values[place]];
            connection.send(&request(&words));
            connection.expect_reply(b"+OK\r\n");
            expect_list(connection, name, &values);
        }
    });
}
