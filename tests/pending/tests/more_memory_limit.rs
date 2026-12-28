use support::{
    OK, count_present, exchange, key, limit_memory, on_connection, request, server_memory,
};

const LIMIT: usize = 20 * 1024 * 1024;
const BOUND: usize = LIMIT * 5 / 2;
const SIZE: usize = 1000;
const KEYS: usize = 4 * LIMIT / SIZE;
const BATCH: usize = 32;
const BATCHES_IN_A_STEP: usize = 128;

#[test]
fn values_set_with_mset_and_setnx() {
    limit_memory("20mb");
    let numbers: Vec<_> = (0..KEYS).collect();
    let value = vec![b'v'; SIZE];
    on_connection(|connection| {
        for name in ["mset", "setnx"] {
            for step in numbers.chunks(BATCH * BATCHES_IN_A_STEP) {
                for batch in step.chunks(BATCH) {
                    let keys: Vec<_> = batch.iter().map(|number| key(name, *number)).collect();
                    if name == "mset" {
                        let mut words: Vec<&[u8]> = vec![b"MSET"];
                        words.extend(keys.iter().flat_map(|key| [&key[..], &value]));
                        exchange(connection, &request(&words), OK);
                    } else {
                        let requests: Vec<_> = keys
                            .iter()
                            .map(|key| request(&[b"SETNX", key, &value]))
                            .collect();
                        exchange(
                            connection,
                            &requests.concat(),
                            &b":1\r\n".repeat(keys.len()),
                        );
                    }
                }
                let memory = server_memory();
                println!("the server uses {memory} bytes of memory");
                assert!(memory < BOUND, "the server uses {memory} bytes of memory");
            }
            let present = count_present(connection, name, 0..KEYS);
            println!("{present} of {KEYS} keys are left");
            assert!(
                present * SIZE > LIMIT / 3,
                "only {present} values of {SIZE} bytes are left"
            );
        }
    });
}
