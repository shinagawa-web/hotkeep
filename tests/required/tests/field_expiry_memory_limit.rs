use support::{
    exchange, expect_fields, key, limit_memory, on_connection, padded, request, server_memory,
};

const LIMIT: usize = 20 * 1024 * 1024;
const BOUND: usize = LIMIT * 5 / 2;
const FIELDS: usize = 10;
const SIZE: usize = 100;
const HASHES: usize = 4 * LIMIT / (FIELDS * SIZE);
const BATCH: usize = 32;
const BATCHES_IN_A_STEP: usize = 128;

fn fields(hash: usize) -> Vec<(Vec<u8>, Vec<u8>)> {
    (0..FIELDS)
        .map(|field| {
            let value = padded(hash * FIELDS + field, SIZE);
            (key("field", field), value)
        })
        .collect()
}

#[test]
fn hashes_with_fields_that_expire() {
    limit_memory("20mb");
    let hashes: Vec<_> = (0..HASHES).collect();
    on_connection(|connection| {
        connection.read_ahead();
        for step in hashes.chunks(BATCH * BATCHES_IN_A_STEP) {
            for batch in step.chunks(BATCH) {
                let mut requests = Vec::new();
                for hash in batch {
                    let (key, fields) = (key("hash", *hash), fields(*hash));
                    let mut words: Vec<&[u8]> =
                        vec![b"HSETEX", &key, b"EX", b"5000", b"FIELDS", b"10"];
                    words.extend(fields.iter().flat_map(|(field, value)| [&field[..], value]));
                    requests.extend(request(&words));
                }
                exchange(connection, &requests, &b":1\r\n".repeat(batch.len()));
            }
            let memory = server_memory();
            println!("the server uses {memory} bytes of memory");
            assert!(memory < BOUND, "the server uses {memory} bytes of memory");
        }
        let mut present = 0;
        for batch in hashes.chunks(BATCH) {
            let requests: Vec<_> = batch
                .iter()
                .map(|hash| request(&[b"HGETALL", &key("hash", *hash)]))
                .collect();
            connection.send(&requests.concat());
            for hash in batch {
                let start = connection.receive_exactly(b"*0\r\n".len());
                if start != b"*0\r\n" {
                    assert_eq!(start, b"*20\r");
                    expect_fields(connection, b"\n", &fields(*hash));
                    present += 1;
                }
            }
        }
        println!("{present} of {HASHES} hashes are left");
        assert!(
            present * FIELDS * SIZE > LIMIT / 4,
            "only {present} hashes are left"
        );
    });
}
