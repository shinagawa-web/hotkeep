use support::{on_connection, request, run, then_disconnect};

const LENGTH: usize = 10_000;
const TOGETHER: usize = 100;

#[test]
fn a_subscriber_that_never_reads_is_closed() {
    then_disconnect(|slow| {
        let subscribed = b"*3\r\n$9\r\nsubscribe\r\n$4\r\nslow\r\n:1\r\n";
        run(slow, "SUBSCRIBE slow", subscribed);
        on_connection(|publisher| {
            let publish = request(&[b"PUBLISH", b"slow", &[b'x'; LENGTH]]).repeat(TOGETHER);
            let mut published = 0;
            loop {
                publisher.send(&publish);
                if publisher.receive_exactly(4 * TOGETHER).ends_with(b":0\r\n") {
                    break;
                }
                published += 1;
                assert!(published < 200, "the subscriber is never closed");
            }
            assert!(published > 30, "closed after only {published} MB");
        });
    });
}
