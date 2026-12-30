use support::{expect_list, key, on_connection, request, run};

const VALUES: usize = 1000;

#[test]
fn copy_of_a_large_list() {
    let mut values: Vec<_> = (0..VALUES).map(|number| key("value", number)).collect();
    values[500] = vec![b'x'; 5000];
    on_connection(|connection| {
        let mut words = vec![&b"RPUSH"[..], b"large-copied"];
        words.extend(values.iter().map(|value| &value[..]));
        connection.send(&request(&words));
        connection.expect_reply(b":1000\r\n");
        run(connection, "COPY large-copied large-copy", b":1\r\n");
        run(connection, "RPUSH large-copied new", b":1001\r\n");
        expect_list(connection, b"large-copy", &values);
        values.push(b"new".to_vec());
        expect_list(connection, b"large-copied", &values);
    });
}
