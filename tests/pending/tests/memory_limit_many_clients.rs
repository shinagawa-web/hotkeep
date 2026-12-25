use std::thread::scope;
use support::{limit_memory, on_connections, set_many_within};

const LIMIT: usize = 20 * 1024 * 1024;
const BOUND: usize = LIMIT * 5 / 2;
const CLIENTS: usize = 32;
const SIZE: usize = 1000;
const KEYS: usize = 6 * LIMIT / SIZE / CLIENTS;

#[test]
fn many_clients_at_the_same_time() {
    limit_memory("20mb");
    on_connections(CLIENTS, |connections| {
        scope(|scope| {
            for (number, connection) in connections.iter_mut().enumerate() {
                let name = format!("client-{number}");
                scope.spawn(move || set_many_within(BOUND, connection, &name, 0..KEYS, SIZE));
            }
        });
    });
}
