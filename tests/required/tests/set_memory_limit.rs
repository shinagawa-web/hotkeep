use support::{
    exchange, expect_members, key, limit_memory, on_connection, padded, request, server_memory,
};

const LIMIT: usize = 20 * 1024 * 1024;
const BOUND: usize = LIMIT * 5 / 2;
const MEMBERS: usize = 10;
const SIZE: usize = 100;
const SETS: usize = 4 * LIMIT / (MEMBERS * SIZE);
const BATCH: usize = 32;
const BATCHES_IN_A_STEP: usize = 128;

fn members(set: usize) -> Vec<Vec<u8>> {
    (0..MEMBERS)
        .map(|member| padded(set * MEMBERS + member, SIZE))
        .collect()
}

#[test]
fn sets_of_10_members() {
    limit_memory("20mb");
    let sets: Vec<_> = (0..SETS).collect();
    on_connection(|connection| {
        connection.read_ahead();
        for step in sets.chunks(BATCH * BATCHES_IN_A_STEP) {
            for batch in step.chunks(BATCH) {
                let mut requests = Vec::new();
                for set in batch {
                    let (key, members) = (key("set", *set), members(*set));
                    let mut words: Vec<&[u8]> = vec![b"SADD", &key];
                    words.extend(members.iter().map(|member| &member[..]));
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
                .map(|set| request(&[b"SMEMBERS", &key("set", *set)]))
                .collect();
            connection.send(&requests.concat());
            for set in batch {
                let start = connection.receive_exactly(b"*0\r\n".len());
                if start != b"*0\r\n" {
                    assert_eq!(start, b"*10\r");
                    expect_members(connection, b"\n", &members(*set));
                    present += 1;
                }
            }
        }
        println!("{present} of {SETS} sets are left");
        assert!(
            present * MEMBERS * SIZE > LIMIT / 4,
            "only {present} sets are left"
        );
    });
}
