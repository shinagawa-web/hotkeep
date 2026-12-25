use std::collections::HashMap;
use std::error::Error;
use std::net::{Ipv4Addr, TcpListener};
use std::num::NonZeroU16;
use std::sync::{LazyLock, Mutex};
use std::{env, mem, thread};

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::runtime::Builder;

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

const REQUEST_LIMIT: u64 = 1024 * 1024;
const ERROR_LIMIT: usize = 128;

static DATA: LazyLock<Mutex<HashMap<Vec<u8>, Vec<u8>>>> = LazyLock::new(Mutex::default);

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
        let runtime = Builder::new_current_thread().enable_io().build()?;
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

async fn accept(listener: tokio::net::TcpListener) {
    loop {
        if let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve(stream));
        }
    }
}

async fn serve(stream: TcpStream) -> Result<()> {
    stream.set_nodelay(true)?;
    let mut stream = BufReader::new(stream);
    loop {
        let request = read_request((&mut stream).take(REQUEST_LIMIT)).await?;
        let reply = answer(request).ok_or("no command")?;
        stream.write_all(&reply).await?;
    }
}

async fn read_request(mut input: impl AsyncBufRead + Unpin) -> Result<Vec<Vec<u8>>> {
    let line = read_line(&mut input).await?;
    let Some(count) = line.strip_prefix(b"*") else {
        let words = line.split(u8::is_ascii_whitespace);
        return Ok(words
            .filter(|word| !word.is_empty())
            .map(<[u8]>::to_vec)
            .collect());
    };
    let mut request = Vec::new();
    for _ in 0..parse_number(count)? {
        let line = read_line(&mut input).await?;
        let length = parse_number(line.strip_prefix(b"$").ok_or("expected '$'")?)?;
        let mut part = Vec::new();
        (&mut input)
            .take(u64::from(length) + 2)
            .read_to_end(&mut part)
            .await?;
        part.strip_suffix(b"\r\n")
            .filter(|part| part.len() == length as usize)
            .ok_or("wrong length")?;
        part.truncate(length as usize);
        request.push(part);
    }
    Ok(request)
}

async fn read_line(input: &mut (impl AsyncBufRead + Unpin)) -> Result<Vec<u8>> {
    let mut line = Vec::new();
    input.read_until(b'\n', &mut line).await?;
    let line = line.strip_suffix(b"\n").ok_or("no end of line")?;
    Ok(line.trim_ascii_end().to_vec())
}

fn parse_number(digits: &[u8]) -> Result<u32> {
    Ok(str::from_utf8(digits)?.parse()?)
}

fn answer(mut request: Vec<Vec<u8>>) -> Option<Vec<u8>> {
    let name = request.first()?.to_ascii_uppercase();
    Some(match (name.as_slice(), request.as_mut_slice()) {
        (b"PING", [_]) => b"+PONG\r\n".to_vec(),
        (b"PING", [_, message]) => bulk(message),
        (b"GET", [_, key]) => match DATA.lock().ok()?.get(key) {
            Some(value) => bulk(value),
            None => b"$-1\r\n".to_vec(),
        },
        (b"DEL", [_, _, ..]) => {
            let mut data = DATA.lock().ok()?;
            let deleted = request[1..].iter().filter_map(|key| data.remove(key));
            format!(":{}\r\n", deleted.count()).into_bytes()
        }
        (b"SET", [_, key, value]) => {
            DATA.lock().ok()?.insert(mem::take(key), mem::take(value));
            b"+OK\r\n".to_vec()
        }
        (b"SET", [_, _, _, _, ..]) => b"-ERR syntax error\r\n".to_vec(),
        (b"PING" | b"GET" | b"SET" | b"DEL", _) => [
            b"-ERR wrong number of arguments for '".as_slice(),
            &name.to_ascii_lowercase(),
            b"' command\r\n",
        ]
        .concat(),
        _ => unknown_command(&request[0], &request[1..]),
    })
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

fn bulk(bytes: &[u8]) -> Vec<u8> {
    [format!("${}\r\n", bytes.len()).as_bytes(), bytes, b"\r\n"].concat()
}
