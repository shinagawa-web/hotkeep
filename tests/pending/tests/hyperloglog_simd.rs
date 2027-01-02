use support::{on_connection, run};

const OFF: &[u8] = b"+disabled\r\n";

#[test]
fn fast_instructions_can_be_switched_off() {
    on_connection(|connection| {
        run(connection, "PFADD simd-one a b c", b":1\r\n");
        run(connection, "PFADD simd-two c d", b":1\r\n");
        run(connection, "PFDEBUG SIMD OFF", OFF);
        run(connection, "PFDEBUG simd off", OFF);
        run(connection, "PFCOUNT simd-one simd-two", b":4\r\n");
        run(
            connection,
            "PFDEBUG SIMD maybe",
            b"-ERR Argument must be ON or OFF\r\n+disabled\r\n",
        );
    });
}
