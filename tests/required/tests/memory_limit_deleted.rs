use support::{count_present, exchange, key, limit_memory, on_connection, request, set_many};

const ROUNDS: usize = 5;
const KEPT: usize = 2000;
const DELETED: usize = 6000;
const SIZE: usize = 1000;

#[test]
fn deleted_keys_make_room() {
    limit_memory("20mb");
    on_connection(|connection| {
        set_many(connection, "kept", 0..KEPT, SIZE);
        for round in 0..ROUNDS {
            let name = format!("deleted-{round}");
            set_many(connection, &name, 0..DELETED, SIZE);
            assert_eq!(count_present(connection, &name, 0..DELETED), DELETED);
            let keys: Vec<_> = (0..DELETED).map(|number| key(&name, number)).collect();
            let mut arguments = vec![b"DEL".as_slice()];
            arguments.extend(keys.iter().map(Vec::as_slice));
            let reply = format!(":{DELETED}\r\n");
            exchange(connection, &request(&arguments), reply.as_bytes());
        }
        assert_eq!(count_present(connection, "kept", 0..KEPT), KEPT);
    });
}
