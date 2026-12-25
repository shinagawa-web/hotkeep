use support::{MISSING, exchange, get, on_connection, request, set};

const GET_COUNT: &[u8] = b"-ERR wrong number of arguments for 'get' command\r\n";
const SET_COUNT: &[u8] = b"-ERR wrong number of arguments for 'set' command\r\n";
const DEL_COUNT: &[u8] = b"-ERR wrong number of arguments for 'del' command\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";

fn check(request: &[u8], error: &[u8]) {
    on_connection(|connection| {
        exchange(connection, request, error);
        exchange(connection, b"*1\r\n$4\r\nPING\r\n", b"+PONG\r\n");
    });
}

#[test]
fn unknown_without_arguments() {
    check(
        b"*1\r\n$4\r\nNOPE\r\n",
        b"-ERR unknown command 'NOPE', with args beginning with: \r\n",
    );
}

#[test]
fn unknown_with_one_argument() {
    check(
        b"*2\r\n$4\r\nNOPE\r\n$3\r\none\r\n",
        b"-ERR unknown command 'NOPE', with args beginning with: 'one' \r\n",
    );
}

#[test]
fn unknown_with_several_arguments() {
    check(
        &request(&[b"NOPE", b"one", b"two", b"three"]),
        b"-ERR unknown command 'NOPE', with args beginning with: 'one' 'two' 'three' \r\n",
    );
}

#[test]
fn unknown_in_lower_case() {
    check(
        &request(&[b"nope", b"one"]),
        b"-ERR unknown command 'nope', with args beginning with: 'one' \r\n",
    );
}

#[test]
fn unknown_in_mixed_case() {
    check(
        &request(&[b"NoPe", b"One"]),
        b"-ERR unknown command 'NoPe', with args beginning with: 'One' \r\n",
    );
}

#[test]
fn unknown_inline() {
    check(
        b"NOPE\r\n",
        b"-ERR unknown command 'NOPE', with args beginning with: \r\n",
    );
    check(
        b"nope one two\r\n",
        b"-ERR unknown command 'nope', with args beginning with: 'one' 'two' \r\n",
    );
}

#[test]
fn unknown_name_with_line_break() {
    check(
        &request(&[b"NO\r\nPE", b"one"]),
        b"-ERR unknown command 'NO  PE', with args beginning with: 'one' \r\n",
    );
}

#[test]
fn unknown_name_with_zero_byte() {
    check(
        &request(&[b"NO\0PE", b"one"]),
        b"-ERR unknown command 'NO', with args beginning with: 'one' \r\n",
    );
}

#[test]
fn unknown_with_line_break_in_argument() {
    check(
        &request(&[b"NOPE", b"a\r\nb", b"c"]),
        b"-ERR unknown command 'NOPE', with args beginning with: 'a  b' 'c' \r\n",
    );
}

#[test]
fn unknown_with_zero_byte_in_argument() {
    check(
        &request(&[b"NOPE", b"a\0b", b"c"]),
        b"-ERR unknown command 'NOPE', with args beginning with: 'a' 'c' \r\n",
    );
}

#[test]
fn unknown_name_not_utf8() {
    check(
        &request(&[b"NO\xffPE", b"one"]),
        b"-ERR unknown command 'NO\xffPE', with args beginning with: 'one' \r\n",
    );
}

#[test]
fn unknown_with_argument_not_utf8() {
    check(
        &request(&[b"NOPE", b"a\xfeb", b"c"]),
        b"-ERR unknown command 'NOPE', with args beginning with: 'a\xfeb' 'c' \r\n",
    );
}

#[test]
fn long_name() {
    let reply = [
        b"-ERR unknown command '".as_slice(),
        &[b'N'; 128],
        b"', with args beginning with: \r\n",
    ]
    .concat();
    check(&request(&[&[b'N'; 128]]), &reply);
    check(&request(&[&[b'N'; 129]]), &reply);
}

#[test]
fn long_argument() {
    let reply = [
        b"-ERR unknown command 'NOPE', with args beginning with: '".as_slice(),
        &[b'a'; 128],
        b"' \r\n",
    ]
    .concat();
    check(&request(&[b"NOPE", &[b'a'; 128]]), &reply);
    check(&request(&[b"NOPE", &[b'a'; 129]]), &reply);
}

#[test]
fn long_name_and_long_argument() {
    check(
        &request(&[&[b'N'; 129], &[b'a'; 129]]),
        &[
            b"-ERR unknown command '".as_slice(),
            &[b'N'; 128],
            b"', with args beginning with: '",
            &[b'a'; 128],
            b"' \r\n",
        ]
        .concat(),
    );
}

#[test]
fn last_argument_is_cut() {
    let reply = [
        b"-ERR unknown command 'NOPE', with args beginning with: '".as_slice(),
        &[b'a'; 60],
        b"' '",
        &[b'b'; 65],
        b"' \r\n",
    ]
    .concat();
    check(&request(&[b"NOPE", &[b'a'; 60], &[b'b'; 65]]), &reply);
    check(&request(&[b"NOPE", &[b'a'; 60], &[b'b'; 66]]), &reply);
}

#[test]
fn arguments_after_the_limit_are_left_out() {
    check(
        &request(&[b"NOPE", &[b'a'; 60], &[b'b'; 61], b"c", b"d"]),
        &[
            b"-ERR unknown command 'NOPE', with args beginning with: '".as_slice(),
            &[b'a'; 60],
            b"' '",
            &[b'b'; 61],
            b"' 'c' \r\n",
        ]
        .concat(),
    );
    check(
        &request(&[b"NOPE", &[b'a'; 60], &[b'b'; 62], b"c", b"d"]),
        &[
            b"-ERR unknown command 'NOPE', with args beginning with: '".as_slice(),
            &[b'a'; 60],
            b"' '",
            &[b'b'; 62],
            b"' \r\n",
        ]
        .concat(),
    );
}

#[test]
fn name_longer_than_a_real_one() {
    check(
        &request(&[b"GETT", b"key"]),
        b"-ERR unknown command 'GETT', with args beginning with: 'key' \r\n",
    );
}

#[test]
fn name_shorter_than_a_real_one() {
    check(
        &request(&[b"GE", b"key"]),
        b"-ERR unknown command 'GE', with args beginning with: 'key' \r\n",
    );
}

#[test]
fn empty_name() {
    check(
        b"*1\r\n$0\r\n\r\n",
        b"-ERR unknown command '', with args beginning with: \r\n",
    );
    check(
        &request(&[b"", b"one"]),
        b"-ERR unknown command '', with args beginning with: 'one' \r\n",
    );
}

#[test]
fn get_without_key() {
    check(&request(&[b"GET"]), GET_COUNT);
}

#[test]
fn del_without_key() {
    check(&request(&[b"DEL"]), DEL_COUNT);
}

#[test]
fn set_without_arguments() {
    check(&request(&[b"SET"]), SET_COUNT);
}

#[test]
fn set_without_value() {
    check(&request(&[b"SET", b"no-value"]), SET_COUNT);
}

#[test]
fn get_with_two_keys() {
    check(&request(&[b"GET", b"two-1", b"two-2"]), GET_COUNT);
}

#[test]
fn set_with_extra_argument() {
    check(&request(&[b"SET", b"too-many", b"value", b"extra"]), SYNTAX);
}

#[test]
fn wrong_count_in_lower_and_mixed_case() {
    check(&request(&[b"get"]), GET_COUNT);
    check(&request(&[b"GeT", b"case-1", b"case-2"]), GET_COUNT);
    check(&request(&[b"set", b"case"]), SET_COUNT);
    check(&request(&[b"SeT"]), SET_COUNT);
    check(&request(&[b"del"]), DEL_COUNT);
    check(&request(&[b"dEl"]), DEL_COUNT);
}

#[test]
fn wrong_count_inline() {
    check(b"GET\r\n", GET_COUNT);
    check(b"gEt inline-1 inline-2\r\n", GET_COUNT);
    check(b"SET inline\r\n", SET_COUNT);
    check(b"SET inline value extra\r\n", SYNTAX);
    check(b"DEL\r\n", DEL_COUNT);
}

#[test]
fn refused_set_keeps_the_value() {
    on_connection(|connection| {
        set(connection, b"kept-by-set", b"old");
        exchange(
            connection,
            &request(&[b"SET", b"kept-by-set", b"new", b"extra"]),
            SYNTAX,
        );
        get(connection, b"kept-by-set", b"$3\r\nold\r\n");
        exchange(connection, &request(&[b"SET", b"kept-by-set"]), SET_COUNT);
        get(connection, b"kept-by-set", b"$3\r\nold\r\n");
    });
}

#[test]
fn refused_get_keeps_the_values() {
    on_connection(|connection| {
        set(connection, b"kept-by-get-1", b"one");
        set(connection, b"kept-by-get-2", b"two");
        exchange(
            connection,
            &request(&[b"GET", b"kept-by-get-1", b"kept-by-get-2"]),
            GET_COUNT,
        );
        get(connection, b"kept-by-get-1", b"$3\r\none\r\n");
        get(connection, b"kept-by-get-2", b"$3\r\ntwo\r\n");
    });
}

#[test]
fn refused_set_creates_no_key() {
    on_connection(|connection| {
        exchange(
            connection,
            &request(&[b"SET", b"only-named", b"value", b"extra"]),
            SYNTAX,
        );
        get(connection, b"only-named", MISSING);
        exchange(connection, &request(&[b"SET", b"only-named"]), SET_COUNT);
        get(connection, b"only-named", MISSING);
    });
}
