use std::error::Error;
use std::io::{self, ErrorKind};
use std::mem;
use std::pin::pin;
use std::sync::Mutex;
use std::time::Instant;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::tcp::WriteHalf;
use tokio::task::yield_now;
use tokio::time::timeout;

use crate::clients::Client;
use crate::copies::Copy;
use crate::counts::Input;
use crate::replicas::{
    Arrived, Link, NOT_APPLIED, POSITION_PAUSE, ask_line, first_of, is_current, link_limit,
    note_copied, note_start, note_whole, show_failed, show_once, tell_when_empty,
};
use crate::valkey_file::{FileReader, Found};
use crate::valkey_link::{
    Answer, File, Id, Line, Part, Place, is_accepted, list_steps, read_answer, write_confirmed,
    write_psync,
};
use crate::{
    Key, REQUEST_LIMIT, Result, database_count, functions, hold, make_room, open, parse_number,
    read_buffered, read_request, send,
};

const CUT: &str = "the file ends too early";
const STREAM_DATABASE: &[u8] = b"repl-stream-db";

static KEPT: Mutex<Option<Kept>> = Mutex::new(None);

#[derive(Clone)]
struct Kept {
    id: Id,
    offset: u64,
    database: usize,
}

enum Start {
    Whole(Id, u64),
    GoesOn(Kept),
}

struct Loading {
    copy: Copy,
    libraries: Vec<Key>,
    database: usize,
    is_whole: bool,
    taken: u64,
}

struct Following<'a> {
    input: BufReader<Input<'a>>,
    output: WriteHalf<'a>,
    socket: std::net::TcpStream,
    client: Client,
    round: u64,
    kept: Kept,
    place: Place,
    arrived: Arrived,
    confirmed: Instant,
}

pub async fn follow(mut link: Link<'_>, port: &[u8], host: Option<&[u8]>) -> Result<()> {
    let start = ask_start(&mut link, port, host).await?;
    link.count_input();
    let (kept, confirmed) = match start {
        Start::Whole(id, offset) => (take_copy(&mut link, id, offset).await?, 0),
        Start::GoesOn(kept) => (kept.clone(), kept.offset),
    };
    link.client.database = kept.database;
    let mut following = Following {
        input: link.input,
        output: link.output,
        socket: link.socket,
        client: link.client,
        round: link.round,
        place: Place::new(kept.offset),
        arrived: Arrived::new(kept.database),
        kept,
        confirmed: Instant::now(),
    };
    let ended = following.run(confirmed).await;
    if !ended.as_ref().is_err_and(|error| is_cut(&**error)) {
        change_kept(link.round, None);
    }
    ended
}

pub fn forget() {
    *hold(&KEPT) = None;
}

fn change_kept(round: u64, next: Option<Kept>) -> Option<()> {
    let mut kept = hold(&KEPT);
    is_current(round).then(|| *kept = next)
}

fn is_cut(error: &(dyn Error + Send + Sync + 'static)) -> bool {
    let error = error.downcast_ref::<io::Error>();
    error.is_some_and(|error| error.kind() != ErrorKind::InvalidData)
}

async fn take_copy(link: &mut Link<'_>, id: Id, offset: u64) -> Result<Kept> {
    note_start(link.round);
    let mut loading = Loading {
        copy: Copy::start(&mut link.client).await,
        libraries: Vec::new(),
        database: 0,
        is_whole: false,
        taken: 0,
    };
    loading.read(&mut link.input, link.round).await?;
    let database = loading.finish(link.round, &mut link.client)?;
    Ok(Kept {
        id,
        offset,
        database,
    })
}

async fn ask_start(link: &mut Link<'_>, port: &[u8], host: Option<&[u8]>) -> Result<Start> {
    for step in list_steps(port, host) {
        let line = ask_line(&step, &mut link.input, &mut link.output).await?;
        is_accepted(&step, &line).then_some(()).ok_or("refused")?;
    }
    let kept = hold(&KEPT).clone();
    let known = kept.as_ref().map(|kept| (&kept.id, kept.offset));
    let mut request = Vec::new();
    write_psync(known, &mut request);
    send(&mut link.output, &mut request).await?;
    match (read_answer(&read_line(&mut link.input).await?)?, kept) {
        (Answer::Whole(id, offset), _) => Ok(Start::Whole(id, offset)),
        (Answer::GoesOn(id), Some(kept)) => Ok(Start::GoesOn(Kept {
            id: id.unwrap_or(kept.id),
            ..kept
        })),
        _ => Err("refused".into()),
    }
}

async fn read_line(input: &mut BufReader<Input<'_>>) -> Result<Vec<u8>> {
    let mut line = Line::default();
    loop {
        let mut rest = fill(input).await?;
        let length = rest.len();
        let taken = line.take(&mut rest)?;
        let used = length - rest.len();
        input.consume(used);
        if let Some(line) = taken {
            return Ok(line);
        }
    }
}

async fn fill<'a>(input: &'a mut BufReader<Input<'_>>) -> Result<&'a [u8]> {
    let bytes = timeout(link_limit(), input.fill_buf()).await??;
    if bytes.is_empty() {
        return Err(io::Error::from(ErrorKind::UnexpectedEof).into());
    }
    Ok(bytes)
}

fn give_up(reason: &str) -> &'static str {
    show_once(&format!(
        "the replica could not take the copy of the primary: {reason}"
    ));
    NOT_APPLIED
}

impl Loading {
    async fn read(&mut self, input: &mut BufReader<Input<'_>>, round: u64) -> Result<()> {
        let mut file = File::default();
        let mut reader = FileReader::new();
        loop {
            let mut rest = fill(input).await?;
            let length = rest.len();
            let has_ended = self.take(&mut file, &mut reader, &mut rest)?;
            let used = length - rest.len();
            input.consume(used);
            note_copied(round, mem::take(&mut self.taken), file.total);
            self.copy.wait(used, round).await;
            if has_ended {
                return Ok(());
            }
            yield_now().await;
        }
    }

    fn take(&mut self, file: &mut File, to: &mut FileReader, rest: &mut &[u8]) -> Result<bool> {
        loop {
            match file.next(rest).map_err(give_up)? {
                Part::Missing => return Ok(false),
                Part::Bytes(bytes) => {
                    self.taken += bytes.len() as u64;
                    to.add(bytes);
                }
                Part::End if self.is_whole => return Ok(true),
                Part::End => return Err(give_up(CUT).into()),
            }
            self.put_all(to)
                .map_err(|error| give_up(&error.to_string()))?;
        }
    }

    fn put_all(&mut self, reader: &mut FileReader) -> Result<()> {
        while let Some(found) = reader.next()? {
            self.put(found)?;
        }
        Ok(())
    }

    fn put(&mut self, found: Found) -> Result<()> {
        match found {
            Found::Entry(entry) => self.copy.put(entry).ok_or(NOT_APPLIED)?,
            Found::Library(text) => {
                functions::check(&text)?;
                self.libraries.push(text);
            }
            Found::Database(database) if database >= database_count() as u64 => {
                let count = database_count();
                return Err(format!("it has database {database}, here are only {count}").into());
            }
            Found::Note([name, database]) if *name == *STREAM_DATABASE => {
                let last = database_count() as i64 - 1;
                self.database = parse_number(&database, 0..=last).unwrap_or(0) as usize;
            }
            Found::End => self.is_whole = true,
            Found::Start | Found::Note(_) | Found::Database(_) | Found::Counts => {}
        }
        Ok(())
    }

    fn finish(mut self, round: u64, client: &mut Client) -> Result<usize> {
        let libraries = functions::pack(self.libraries.iter());
        let words = [&b"FUNCTION"[..], b"RESTORE", &libraries, b"FLUSH"];
        let request = words.map(Key::from).into();
        let added = self.copy.add(request, round, client);
        added.ok_or(NOT_APPLIED)?;
        self.copy.finish(round, client).ok_or(NOT_APPLIED)?;
        open(self.database);
        Ok(self.database)
    }
}

impl Following<'_> {
    async fn run(&mut self, confirmed: u64) -> Result<()> {
        self.note()?;
        self.confirm(confirmed).await?;
        loop {
            let mut request = Vec::new();
            if let Some(length) = read_buffered(self.input.buffer(), &mut request) {
                self.input.consume(length);
            } else {
                self.apply()?;
                request = self.wait().await?;
                yield_now().await;
            }
            self.take(request).await?;
            if self.confirmed.elapsed() >= POSITION_PAUSE {
                self.apply()?;
                self.confirm(self.kept.offset).await?;
            }
        }
    }

    async fn wait(&mut self) -> Result<Vec<Key>> {
        let waiting = timeout(link_limit(), self.wait_and_confirm());
        waiting.await.map_err(io::Error::from)?
    }

    async fn wait_and_confirm(&mut self) -> Result<Vec<Key>> {
        let mut next = pin!(read_request((&mut self.input).take(REQUEST_LIMIT), true));
        let start = Instant::now();
        while start.elapsed() < link_limit() {
            make_room().await;
            let (arrived, client) = (&mut self.arrived, &mut self.client);
            let telling = tell_when_empty(&self.socket, arrived, self.round, client);
            let pause = POSITION_PAUSE.saturating_sub(self.confirmed.elapsed());
            if let Ok(request) = timeout(pause, first_of(next.as_mut(), telling)).await {
                return Ok(request?);
            }
            write_offset(&mut self.output, self.kept.offset).await?;
            self.confirmed = Instant::now();
        }
        Err(io::Error::from(ErrorKind::TimedOut).into())
    }

    async fn take(&mut self, mut request: Vec<Key>) -> Result<()> {
        let asked = self.place.take(&request)?;
        request[0].make_ascii_uppercase();
        if let Some(offset) = asked {
            self.apply()?;
            self.confirm(offset).await?;
        }
        if matches!(&*request[0], b"PING" | b"REPLCONF") {
            return Ok(());
        }
        let name = request[0].clone();
        self.arrived.add(request).ok_or_else(|| {
            show_failed(&name);
            NOT_APPLIED
        })?;
        if self.arrived.is_full() {
            self.apply()?;
        }
        Ok(())
    }

    fn apply(&mut self) -> Result<()> {
        if self.arrived.in_multi {
            return Ok(());
        }
        change_kept(self.round, None).ok_or(NOT_APPLIED)?;
        let applied = self.arrived.apply(self.round, &mut self.client);
        applied.ok_or(NOT_APPLIED)?;
        self.kept.offset = self.place.whole();
        self.kept.database = self.arrived.database();
        self.note()
    }

    fn note(&self) -> Result<()> {
        change_kept(self.round, Some(self.kept.clone())).ok_or(NOT_APPLIED)?;
        note_whole(self.round, self.kept.offset, &self.kept.id);
        Ok(())
    }

    async fn confirm(&mut self, offset: u64) -> io::Result<()> {
        self.confirmed = Instant::now();
        write_offset(&mut self.output, offset).await
    }
}

async fn write_offset(output: &mut WriteHalf<'_>, offset: u64) -> io::Result<()> {
    let mut bytes = Vec::new();
    write_confirmed(offset, &mut bytes);
    send(output, &mut bytes).await
}
