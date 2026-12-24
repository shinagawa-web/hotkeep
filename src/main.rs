use std::io::{BufRead, BufReader, Read, Result, Write};
use std::net::{TcpListener, TcpStream};

fn words(reader: &mut BufReader<TcpStream>, line: &str) -> Result<Vec<Vec<u8>>> {
    let Some(count) = line.strip_prefix('*') else {
        return Ok(line.split_whitespace().map(|word| word.into()).collect());
    };
    let mut words = Vec::new();
    for _ in 0..count.trim().parse().unwrap() {
        let mut length = String::new();
        reader.read_line(&mut length)?;
        let length: usize = length[1..].trim().parse().unwrap();
        let mut word = vec![0; length + 2];
        reader.read_exact(&mut word)?;
        word.truncate(length);
        words.push(word);
    }
    Ok(words)
}

fn serve(mut stream: TcpStream) -> Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let words = words(&mut reader, &line)?;
        let reply = match &words[1..] {
            [] => b"+PONG\r\n".to_vec(),
            [word] => [format!("${}\r\n", word.len()).as_bytes(), word, b"\r\n"].concat(),
            [a, b] if a == b"SET" => {
                stream.write_all(b)?;
                Vec::new()
            }
            _ => b"-ERR wrong number of arguments for 'ping' command\r\n".to_vec(),
        };
        stream.write_all(&reply)?;
    }
}

fn main() -> Result<()> {
    let port = std::env::args().nth(2).unwrap().parse().unwrap();
    for stream in TcpListener::bind(("127.0.0.1", port))?.incoming() {
        std::thread::spawn(|| serve(stream.unwrap()));
    }
    Ok(())
}
