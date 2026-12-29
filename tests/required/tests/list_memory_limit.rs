use support::{array, exchange, key, limit_memory, on_connection, padded, request, server_memory};

const LIMIT: usize = 20 * 1024 * 1024;
const BOUND: usize = LIMIT * 5 / 2;
const VALUES: usize = 10;
const SIZE: usize = 100;
const LISTS: usize = 4 * LIMIT / (VALUES * SIZE);
const BATCH: usize = 32;
const BATCHES_IN_A_STEP: usize = 128;

fn values(list: usize) -> Vec<Vec<u8>> {
    (0..VALUES)
        .map(|value| padded(list * VALUES + value, SIZE))
        .collect()
}

#[test]
fn lists_of_10_values() {
    limit_memory("20mb");
    let lists: Vec<_> = (0..LISTS).collect();
    on_connection(|connection| {
        connection.read_ahead();
        for step in lists.chunks(BATCH * BATCHES_IN_A_STEP) {
            for batch in step.chunks(BATCH) {
                let mut requests = Vec::new();
                for list in batch {
                    let (key, values) = (key("list", *list), values(*list));
                    let mut words: Vec<&[u8]> = vec![b"RPUSH", &key];
                    words.extend(values.iter().map(|value| &value[..]));
                    requests.extend(request(&words));
                }
                exchange(connection, &requests, &b":10\r\n".repeat(batch.len()));
            }
            let memory = server_memory();
            println!("the server uses {memory} bytes of memory");
            assert!(memory < BOUND, "the server uses {memory} bytes of memory");
        }
        let mut present = 0;
        for batch in lists.chunks(BATCH) {
            let requests: Vec<_> = batch
                .iter()
                .map(|list| request(&[b"LRANGE", &key("list", *list), b"0", b"-1"]))
                .collect();
            connection.send(&requests.concat());
            for list in batch {
                let start = connection.receive_exactly(b"*0\r\n".len());
                if start != b"*0\r\n" {
                    let expected = array(&values(*list));
                    assert_eq!(start, expected[..start.len()]);
                    connection.expect_reply(&expected[start.len()..]);
                    present += 1;
                }
            }
        }
        println!("{present} of {LISTS} lists are left");
        assert!(
            present * VALUES * SIZE > LIMIT / 4,
            "only {present} lists are left"
        );
    });
}
