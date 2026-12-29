use support::{array, exchange, key, limit_memory, on_connection, padded, request, server_memory};

const LIMIT: usize = 20 * 1024 * 1024;
const BOUND: usize = LIMIT * 5 / 2;
const MEMBERS: usize = 10;
const SIZE: usize = 100;
const SORTED_SETS: usize = 4 * LIMIT / (MEMBERS * SIZE);
const BATCH: usize = 32;
const BATCHES_IN_A_STEP: usize = 128;

fn members(set: usize) -> Vec<Vec<u8>> {
    (0..MEMBERS)
        .map(|member| padded(set * MEMBERS + member, SIZE))
        .collect()
}

#[test]
fn sorted_sets_of_10_members() {
    limit_memory("20mb");
    let sets: Vec<_> = (0..SORTED_SETS).collect();
    on_connection(|connection| {
        connection.read_ahead();
        for step in sets.chunks(BATCH * BATCHES_IN_A_STEP) {
            for batch in step.chunks(BATCH) {
                let mut requests = Vec::new();
                for set in batch {
                    let (key, members) = (key("zset", *set), members(*set));
                    let mut words: Vec<&[u8]> = vec![b"ZADD", &key];
                    for member in &members {
                        words.extend([b"1.5", &member[..]]);
                    }
                    requests.extend(request(&words));
                }
                exchange(connection, &requests, &b":10\r\n".repeat(batch.len()));
            }
            let memory = server_memory();
            println!("the server uses {memory} bytes of memory");
            assert!(memory < BOUND, "the server uses {memory} bytes of memory");
        }
        let mut present = 0;
        for batch in sets.chunks(BATCH) {
            let requests: Vec<_> = batch
                .iter()
                .map(|set| request(&[b"ZRANGE", &key("zset", *set), b"0", b"-1"]))
                .collect();
            connection.send(&requests.concat());
            for set in batch {
                let start = connection.receive_exactly(b"*0\r\n".len());
                if start != b"*0\r\n" {
                    let expected = array(&members(*set));
                    assert_eq!(start, expected[..start.len()]);
                    connection.expect_reply(&expected[start.len()..]);
                    present += 1;
                }
            }
        }
        println!("{present} of {SORTED_SETS} sorted sets are left");
        assert!(
            present * MEMBERS * SIZE > LIMIT / 4,
            "only {present} sorted sets are left"
        );
    });
}
