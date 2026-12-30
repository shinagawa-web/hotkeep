use support::{Connection, array, on_connection, run};

const COUNT: usize = 100;

fn name(number: usize) -> String {
    format!("n{number:03}")
}

fn expect_order(connection: &mut Connection, order: &[usize]) {
    let names: Vec<_> = order.iter().copied().map(name).collect();
    run(connection, "ZRANGE moved 0 -1", &array(&names));
    for (rank, name) in names.iter().enumerate() {
        let reply = format!(":{rank}\r\n");
        run(connection, &format!("ZRANK moved {name}"), reply.as_bytes());
    }
}

#[test]
fn members_that_move_are_found_at_their_new_places() {
    on_connection(|connection| {
        for place in 0..COUNT {
            let line = format!("ZADD moved {place} {}", name(place));
            run(connection, &line, b":1\r\n");
        }
        let mut order: Vec<_> = (0..COUNT).collect();
        run(connection, "ZADD moved 200.5 n010", b":0\r\n");
        order.remove(10);
        order.push(10);
        expect_order(connection, &order);
        run(connection, "ZINCRBY moved -100 n090", b"$3\r\n-10\r\n");
        order.retain(|place| *place != 90);
        order.insert(0, 90);
        expect_order(connection, &order);
        run(connection, "ZINCRBY moved 0.5 n050", b"$4\r\n50.5\r\n");
        expect_order(connection, &order);
    });
}
