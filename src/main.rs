use std::collections::HashMap;
use std::error::Error;
use std::future::poll_fn;
use std::io::{self, ErrorKind, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::num::NonZeroU16;
use std::ops::RangeInclusive;
use std::pin::pin;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::task::Poll;
use std::time::Duration;
use std::{array, env, mem, thread};

use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, Take, copy,
    sink,
};
use tokio::net::TcpStream;
use tokio::runtime::Builder;
use tokio::time::{sleep, timeout};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
type Table = HashMap<Vec<u8>, Vec<u8>>;

const REQUEST_LIMIT: u64 = 1024 * 1024 * 1024;
const ARGUMENT_MEMORY: u64 = 56;
const PIECE: usize = 65536;
const LINE_LIMIT: u64 = 65536;
const COUNT_LIMIT: i64 = 2147483647;
const LENGTH_LIMIT: i64 = 536870912;
const ERROR_LIMIT: usize = 128;
const REPLIES_LIMIT: usize = 65536;
const BULK_EXTRA: usize = 32;
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);
const CLOSE_LIMIT: Duration = Duration::from_secs(1);

const SHARDS: usize = 64;
const HASH_START: u64 = 0xcbf2_9ce4_8422_2325;
const HASH_FACTOR: u64 = 0x0100_0000_01b3;

static DATA: LazyLock<[Shard; SHARDS]> = LazyLock::new(|| array::from_fn(|_| Shard::default()));

#[derive(Default)]
#[repr(align(128))]
struct Shard(Mutex<Table>);

fn main() -> Result<()> {
    let arguments = env::args().skip(1).collect::<Vec<_>>().join(" ");
    let port = arguments
        .strip_prefix("--port ")
        .and_then(|port| port.parse::<NonZeroU16>().ok())
        .ok_or("usage: hotkeep --port <port>")?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port.get()))?;
    listener.set_nonblocking(true)?;

    let mut workers = Vec::new();
    for _ in 0..thread::available_parallelism()?.get() {
        let runtime = Builder::new_current_thread()
            .enable_all()
            .event_interval(128)
            .build()?;
        let listener = listener.try_clone()?;
        let listener = runtime.block_on(async { tokio::net::TcpListener::from_std(listener) })?;
        workers.push((runtime, listener));
    }
    thread::scope(|scope| {
        for (runtime, listener) in workers {
            scope.spawn(move || runtime.block_on(accept(listener)));
        }
        Ok(())
    })
}

fn lock_shard(key: &[u8]) -> Option<MutexGuard<'static, Table>> {
    let hash = key.iter().fold(HASH_START, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(HASH_FACTOR)
    });
    let shard = (hash ^ (hash >> 32)) as usize % SHARDS;
    DATA[shard].0.lock().ok()
}

async fn accept(listener: tokio::net::TcpListener) {
    loop {
        if let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve(stream));
        } else {
            sleep(ACCEPT_PAUSE).await;
        }
    }
}

async fn serve(mut stream: TcpStream) -> Result<()> {
    stream.set_nodelay(true)?;
    let (input, mut output) = stream.split();
    let mut input = BufReader::new(input);
    let mut protocol = 2;
    let mut replies = Vec::new();
    loop {
        let request = if let Some((request, length)) = read_buffered(input.buffer()) {
            input.consume(length);
            Ok(request)
        } else {
            let mut next = pin!(read_request((&mut input).take(REQUEST_LIMIT)));
            match poll_fn(|context| Poll::Ready(next.as_mut().poll(context))).await {
                Poll::Ready(request) => request,
                Poll::Pending => {
                    if !replies.is_empty() {
                        let_others_read().await;
                        send(&mut output, &mut replies).await?;
                    }
                    next.await
                }
            }
        };
        let answered = match request {
            Ok(request) if request.is_empty() => continue,
            Ok(request) => answer(request, &mut protocol, &mut output, &mut replies).await,
            Err(error) => {
                if error.kind() == ErrorKind::InvalidData {
                    replies.extend(format!("-ERR Protocol error: {error}\r\n").into_bytes());
                }
                None
            }
        };
        if answered.is_none() {
            output.write_all(&replies).await?;
            output.shutdown().await?;
            let _ = timeout(CLOSE_LIMIT, copy(&mut input, &mut sink())).await;
            return Ok(());
        }
        if replies.len() >= REPLIES_LIMIT {
            send(&mut output, &mut replies).await?;
        }
    }
}

async fn send(output: &mut (impl AsyncWrite + Unpin), replies: &mut Vec<u8>) -> io::Result<()> {
    output.write_all(replies).await?;
    if replies.capacity() > REPLIES_LIMIT {
        *replies = Vec::new();
    } else {
        replies.clear();
    }
    Ok(())
}

async fn let_others_read() {
    let mut waited = false;
    poll_fn(|context| {
        if mem::replace(&mut waited, true) {
            return Poll::Ready(());
        }
        context.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}

fn read_buffered(buffer: &[u8]) -> Option<(Vec<Vec<u8>>, usize)> {
    let mut rest = buffer;
    let count = buffered_number(&mut rest, b'*', i64::MIN..=COUNT_LIMIT)?;
    let mut request = Vec::new();
    for _ in 0..count {
        let length = buffered_number(&mut rest, b'$', 0..=LENGTH_LIMIT)?;
        let (part, after) = rest.split_at_checked(usize::try_from(length).ok()?)?;
        rest = after.strip_prefix(b"\r\n")?;
        request.push(part.to_vec());
    }
    Some((request, buffer.len() - rest.len()))
}

fn buffered_number(rest: &mut &[u8], kind: u8, allowed: RangeInclusive<i64>) -> Option<i64> {
    let line = rest.strip_prefix(&[kind])?;
    let end = line.iter().position(|byte| *byte == b'\r')?;
    let (digits, after) = line.split_at(end);
    *rest = after.strip_prefix(b"\r\n")?;
    parse_number(digits, allowed)
}

async fn read_request(mut input: Take<impl AsyncBufRead + Unpin>) -> io::Result<Vec<Vec<u8>>> {
    if input.fill_buf().await?.first() != Some(&b'*') {
        let line = read_until(&mut input, b'\n', "too big inline request").await?;
        if line.contains(&0) {
            return Err(protocol_error("embedded NUL byte in inline request"));
        }
        return split_words(&line).ok_or_else(|| protocol_error("unbalanced quotes in request"));
    }
    let line = read_line(&mut input, "too big mbulk count string").await?;
    let count = parse_number(&line[1..], i64::MIN..=COUNT_LIMIT)
        .ok_or_else(|| protocol_error("invalid multibulk length"))?;
    let mut request = Vec::new();
    for _ in 0..count {
        let line = read_line(&mut input, "too big bulk count string").await?;
        let length = line.strip_prefix(b"$").ok_or_else(|| {
            let first = line.first().filter(|byte| **byte != b'\n');
            let first = char::from(*first.unwrap_or(&b' '));
            protocol_error(&format!("expected '$', got '{first}'"))
        })?;
        let length = parse_number(length, 0..=LENGTH_LIMIT)
            .ok_or_else(|| protocol_error("invalid bulk length"))?;
        input.set_limit(input.limit().saturating_sub(ARGUMENT_MEMORY));
        let length = usize::try_from(length).map_err(io::Error::other)?;
        let mut part = Vec::new();
        while part.len() < length {
            let start = part.len();
            part.resize(length.min(start + PIECE), 0);
            input.read_exact(&mut part[start..]).await?;
        }
        part.shrink_to_fit();
        read_end(&mut input, *b"\r\n").await?;
        request.push(part);
    }
    Ok(request)
}

async fn read_line(input: &mut (impl AsyncBufRead + Unpin), too_long: &str) -> io::Result<Vec<u8>> {
    let line = read_until(input, b'\r', too_long).await?;
    read_end(input, *b"\n").await?;
    Ok(line)
}

async fn read_until(
    input: &mut (impl AsyncBufRead + Unpin),
    end: u8,
    too_long: &str,
) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    let mut input = input.take(LINE_LIMIT + 1);
    input.read_until(end, &mut line).await?;
    if line.pop_if(|last| *last == end).is_some() {
        Ok(line)
    } else if input.limit() == 0 {
        Err(protocol_error(too_long))
    } else {
        Err(ErrorKind::UnexpectedEof.into())
    }
}

async fn read_end<const LENGTH: usize>(
    input: &mut (impl AsyncBufRead + Unpin),
    expected: [u8; LENGTH],
) -> io::Result<()> {
    let mut end = [0; LENGTH];
    input.read_exact(&mut end).await?;
    if end != expected {
        return Err(protocol_error("invalid CRLF in request"));
    }
    Ok(())
}

fn protocol_error(text: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, text)
}

fn parse_number(digits: &[u8], allowed: RangeInclusive<i64>) -> Option<i64> {
    let number = str::from_utf8(digits).ok()?.parse().ok()?;
    (allowed.contains(&number) && number.to_string().as_bytes() == digits).then_some(number)
}

fn split_words(line: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut words = Vec::new();
    let mut word = None::<Vec<u8>>;
    let mut quote = None;
    let mut rest = line.strip_suffix(b"\r").unwrap_or(line);
    while let Some((&byte, after)) = rest.split_first() {
        rest = after;
        match (quote, byte) {
            (Some(open), _) if open == byte => quote = None,
            (Some(open), b'\\') => {
                let (byte, after) = read_escape(open, rest).unwrap_or((byte, rest));
                word.get_or_insert_default().push(byte);
                rest = after;
            }
            (None, b'\'' | b'"') => {
                quote = Some(byte);
                word.get_or_insert_default();
            }
            (None, _) if byte.is_ascii_whitespace() => words.extend(word.take()),
            _ => word.get_or_insert_default().push(byte),
        }
    }
    words.extend(word);
    quote.is_none().then_some(words)
}

fn read_escape(quote: u8, text: &[u8]) -> Option<(u8, &[u8])> {
    let (&escaped, rest) = text.split_first()?;
    if rest.is_empty() || (quote == b'\'' && escaped != b'\'') {
        return None;
    }
    let byte = match escaped {
        b'n' => b'\n',
        b'r' => b'\r',
        b't' => b'\t',
        b'a' => 7,
        b'b' => 8,
        b'x' => return Some(read_hexadecimal(rest).unwrap_or((escaped, rest))),
        _ => escaped,
    };
    Some((byte, rest))
}

fn read_hexadecimal(text: &[u8]) -> Option<(u8, &[u8])> {
    let (digits, rest) = text.split_at_checked(2)?;
    let digits = str::from_utf8(digits).ok()?;
    let byte = u8::from_str_radix(digits, 16).ok()?;
    (!digits.starts_with('+')).then_some((byte, rest))
}

async fn answer(
    mut request: Vec<Vec<u8>>,
    protocol: &mut i64,
    output: &mut (impl AsyncWrite + Unpin),
    replies: &mut Vec<u8>,
) -> Option<()> {
    let name = request.first()?.to_ascii_uppercase();
    match (name.as_slice(), request.as_mut_slice()) {
        (b"POST" | b"HOST:", _) => return None,
        (b"PING", [_]) => replies.extend(b"+PONG\r\n"),
        (b"PING" | b"ECHO", [_, message]) => bulk(message, replies)?,
        (b"INFO", [_, sections @ ..]) => info(sections, *protocol, replies)?,
        (b"QUIT", _) => {
            replies.extend(b"+OK\r\n");
            return None;
        }
        (b"HELLO", [_]) => replies.extend(describe_server(*protocol)),
        (b"HELLO", [_, version]) => match parse_number(version, i64::MIN..=i64::MAX) {
            Some(version @ 2..=3) => {
                *protocol = version;
                replies.extend(describe_server(version));
            }
            Some(_) => replies.extend(b"-NOPROTO unsupported protocol version\r\n"),
            None => {
                replies.extend(b"-ERR Protocol version is not an integer or out of range\r\n");
            }
        },
        (b"GET", [_, key]) => get(key, *protocol, replies)?,
        (b"MGET", [_, _, ..]) => {
            replies.extend(format!("*{}\r\n", request.len() - 1).into_bytes());
            for key in &request[1..] {
                get(key, *protocol, replies)?;
                if replies.len() >= REPLIES_LIMIT {
                    send(output, replies).await.ok()?;
                }
            }
        }
        (b"EXISTS", [_, _, ..]) => {
            let mut found = 0;
            for key in &request[1..] {
                found += usize::from(lock_shard(key)?.contains_key(key));
            }
            replies.extend(format!(":{found}\r\n").into_bytes());
        }
        (b"INCR", [_, key]) => add(key, 1, replies)?,
        (b"DECR", [_, key]) => add(key, -1, replies)?,
        (b"DEL", [_, _, ..]) => {
            let mut deleted = 0;
            for key in &request[1..] {
                let removed = lock_shard(key)?.remove_entry(key);
                deleted += usize::from(removed.is_some());
            }
            replies.extend(format!(":{deleted}\r\n").into_bytes());
        }
        (b"SET", [_, key, value]) => {
            let mut shard = lock_shard(key)?;
            let replaced = shard.insert(mem::take(key), mem::take(value));
            drop(shard);
            drop(replaced);
            replies.extend(b"+OK\r\n");
        }
        (b"SET", [_, _, _, _, ..]) | (b"HELLO", _) => replies.extend(b"-ERR syntax error\r\n"),
        (
            b"PING" | b"ECHO" | b"GET" | b"MGET" | b"EXISTS" | b"SET" | b"DEL" | b"INCR" | b"DECR",
            _,
        ) => {
            replies.extend(b"-ERR wrong number of arguments for '");
            replies.extend(name.to_ascii_lowercase());
            replies.extend(b"' command\r\n");
        }
        _ => replies.extend(unknown_command(&request[0], &request[1..])),
    }
    Some(())
}

fn info(sections: &[Vec<u8>], protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let persistence = |section: &Vec<u8>| section.eq_ignore_ascii_case(b"persistence");
    let text = if sections.is_empty() || sections.iter().any(persistence) {
        "# Persistence\r\nloading:0\r\n"
    } else {
        ""
    };
    if protocol == 3 {
        let text = format!("txt:{text}");
        replies.extend(format!("={}\r\n{text}\r\n", text.len()).into_bytes());
    } else {
        bulk(text.as_bytes(), replies)?;
    }
    Some(())
}

fn get(key: &[u8], protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    match lock_shard(key)?.get(key) {
        Some(value) => bulk(value, replies)?,
        None if protocol == 3 => replies.extend(b"_\r\n"),
        None => replies.extend(b"$-1\r\n"),
    }
    Some(())
}

fn add(key: &mut Vec<u8>, step: i64, replies: &mut Vec<u8>) -> Option<()> {
    let mut shard = lock_shard(key)?;
    let number = match shard.get(key) {
        Some(value) => parse_number(value, i64::MIN..=i64::MAX),
        None => Some(0),
    };
    match number.map(|number| number.checked_add(step)) {
        Some(Some(sum)) => {
            shard.insert(mem::take(key), sum.to_string().into_bytes());
            replies.extend(format!(":{sum}\r\n").into_bytes());
        }
        Some(None) => replies.extend(b"-ERR increment or decrement would overflow\r\n"),
        None => replies.extend(b"-ERR value is not an integer or out of range\r\n"),
    }
    Some(())
}

fn describe_server(protocol: i64) -> Vec<u8> {
    let version = env!("CARGO_PKG_VERSION");
    let start = if protocol == 3 { "%3" } else { "*6" };
    let fields = [
        start,
        "$6\r\nserver\r\n$7\r\nhotkeep",
        &format!("$7\r\nversion\r\n${}\r\n{version}", version.len()),
        &format!("$5\r\nproto\r\n:{protocol}\r\n"),
    ];
    fields.join("\r\n").into_bytes()
}

fn unknown_command(name: &[u8], arguments: &[Vec<u8>]) -> Vec<u8> {
    let mut beginning = Vec::new();
    for argument in arguments {
        if beginning.len() >= ERROR_LIMIT {
            break;
        }
        let shown = shorten(argument, ERROR_LIMIT - beginning.len());
        beginning.extend([b"'", shown.as_slice(), b"' "].concat());
    }
    [
        b"-ERR unknown command '".as_slice(),
        &shorten(name, ERROR_LIMIT),
        b"', with args beginning with: ",
        &beginning,
        b"\r\n",
    ]
    .concat()
}

fn shorten(bytes: &[u8], limit: usize) -> Vec<u8> {
    let bytes = bytes.iter().take(limit).take_while(|byte| **byte != 0);
    bytes
        .map(|byte| match byte {
            b'\r' | b'\n' => b' ',
            _ => *byte,
        })
        .collect()
}

fn bulk(bytes: &[u8], replies: &mut Vec<u8>) -> Option<()> {
    replies.reserve(bytes.len() + BULK_EXTRA);
    write!(replies, "${}\r\n", bytes.len()).ok()?;
    replies.extend(bytes);
    replies.extend(b"\r\n");
    Some(())
}
