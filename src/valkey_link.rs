use std::mem;

use crate::replicas::write_request;
use crate::{Key, Outcome, parse_number};

const VERSION: &[u8] = b"9.2.2";
const MARK: usize = 40;
const LINE_LIMIT: usize = 1024;
const BAD_LINE: &str = "wrong line from the primary";
const LONG_LINE: &str = "too long line from the primary";
const BAD_ANSWER: &str = "wrong answer to PSYNC";
const BAD_HEAD: &str = "wrong head of the file";
const BAD_REQUEST: &str = "wrong request in the stream";

pub type Id = [u8; MARK];

#[derive(Default)]
pub struct Line {
    bytes: Vec<u8>,
}

#[derive(Debug, PartialEq)]
pub enum Answer {
    Whole(Id, u64),
    GoesOn(Option<Id>),
    Later,
    Refused,
}

#[derive(Debug, PartialEq)]
pub enum Part<'a> {
    Missing,
    Bytes(&'a [u8]),
    End,
}

enum Form {
    Counted(u64),
    Marked(Id, usize),
}

#[derive(Default)]
pub struct File {
    line: Line,
    form: Option<Form>,
    pub total: u64,
}

pub struct Place {
    offset: u64,
    whole: u64,
    in_multi: bool,
}

pub fn list_steps<'a>(port: &'a [u8], host: Option<&'a [u8]>) -> Vec<Vec<&'a [u8]>> {
    let mut steps: Vec<Vec<&[u8]>> = vec![
        vec![b"PING"],
        vec![b"REPLCONF", b"listening-port", port],
        vec![b"REPLCONF", b"capa", b"eof", b"capa", b"psync2"],
        vec![b"REPLCONF", b"version", VERSION],
    ];
    steps.extend(host.map(|host| vec![&b"REPLCONF"[..], b"ip-address", host]));
    steps
}

pub fn is_accepted(step: &[&[u8]], line: &[u8]) -> bool {
    let may_be_refused = matches!(step, [_, b"version", _]);
    line.starts_with(b"+")
        || (step == [b"PING"] && line.starts_with(b"-NOAUTH"))
        || (may_be_refused && line.starts_with(b"-ERR"))
}

pub fn write_psync(known: Option<(&Id, u64)>, bytes: &mut Vec<u8>) {
    let next = known.map_or("-1".into(), |(_, offset)| (offset + 1).to_string());
    let id = known.map_or(&b"?"[..], |(id, _)| id);
    write_request(&[b"PSYNC", id, next.as_bytes()], bytes);
}

pub fn write_confirmed(offset: u64, bytes: &mut Vec<u8>) {
    let offset = offset.to_string();
    write_request(&[b"REPLCONF", b"ACK", offset.as_bytes()], bytes);
}

impl Line {
    pub fn take(&mut self, rest: &mut &[u8]) -> Outcome<Option<Vec<u8>>> {
        while self.bytes.is_empty()
            && let Some(after) = rest.strip_prefix(b"\n")
        {
            *rest = after;
        }
        let end = rest.iter().position(|byte| *byte == b'\n');
        let (part, after) = rest.split_at(end.map_or(rest.len(), |end| end + 1));
        let is_short = self.bytes.len() + part.len() <= LINE_LIMIT;
        is_short.then_some(()).ok_or(LONG_LINE)?;
        self.bytes.extend(part);
        *rest = after;
        if end.is_none() {
            return Ok(None);
        }
        let mut line = mem::take(&mut self.bytes);
        let is_right = line.ends_with(b"\r\n");
        line.truncate(line.len().saturating_sub(2));
        let is_right = is_right && !line.contains(&b'\r');
        is_right.then_some(Some(line)).ok_or(BAD_LINE)
    }
}

fn read_id(text: &[u8]) -> Option<Id> {
    let id = Id::try_from(text).ok()?;
    id.iter().all(u8::is_ascii_alphanumeric).then_some(id)
}

fn read_count(digits: &[u8]) -> Option<u64> {
    parse_number(digits, 0..=i64::MAX)?.try_into().ok()
}

pub fn read_answer(line: &[u8]) -> Outcome<Answer> {
    let words: Vec<_> = line.split(|byte| *byte == b' ').collect();
    let answer = match &*words {
        [b"+FULLRESYNC", id, offset] => read_id(id).zip(read_count(offset)).map(whole_answer),
        [b"+CONTINUE"] => Some(Answer::GoesOn(None)),
        [b"+CONTINUE", id] => read_id(id).map(|id| Answer::GoesOn(Some(id))),
        [b"-NOMASTERLINK" | b"-LOADING", ..] => Some(Answer::Later),
        [name, ..] if name.starts_with(b"-") => Some(Answer::Refused),
        _ => None,
    };
    answer.ok_or(BAD_ANSWER)
}

fn whole_answer((id, offset): (Id, u64)) -> Answer {
    Answer::Whole(id, offset)
}

fn read_head(line: &[u8]) -> Outcome<Form> {
    let form = match line.strip_prefix(b"$EOF:") {
        Some(mark) => read_id(mark).map(|mark| Form::Marked(mark, 0)),
        None => line
            .strip_prefix(b"$")
            .and_then(read_count)
            .map(Form::Counted),
    };
    form.ok_or(BAD_HEAD)
}

impl File {
    pub fn next<'a, 'b: 'a>(&'a mut self, rest: &mut &'b [u8]) -> Outcome<Part<'a>> {
        if self.form.is_none()
            && let Some(line) = self.line.take(rest)?
        {
            let form = read_head(&line)?;
            if let Form::Counted(total) = form {
                self.total = total;
            }
            self.form = Some(form);
        }
        Ok(match &mut self.form {
            None => Part::Missing,
            Some(Form::Counted(left)) => next_counted(left, rest),
            Some(Form::Marked(mark, held)) => next_marked(mark, held, rest),
        })
    }
}

fn next_counted<'a>(left: &mut u64, rest: &mut &'a [u8]) -> Part<'a> {
    if *left == 0 {
        return Part::End;
    }
    let length = usize::try_from(*left).map_or(rest.len(), |left| left.min(rest.len()));
    *left -= length as u64;
    hand_out(length, rest)
}

fn hand_out<'a>(length: usize, rest: &mut &'a [u8]) -> Part<'a> {
    let (bytes, after) = rest.split_at(length);
    *rest = after;
    if bytes.is_empty() {
        Part::Missing
    } else {
        Part::Bytes(bytes)
    }
}

fn next_marked<'a, 'b: 'a>(mark: &'a Id, held: &mut usize, rest: &mut &'b [u8]) -> Part<'a> {
    if rest.is_empty() {
        return Part::Missing;
    }
    let skipped = count_skipped(mark, *held, rest);
    if skipped > 0 {
        *held -= skipped;
        return Part::Bytes(&mark[..skipped]);
    }
    if *held == 0 {
        let start = find_mark(mark, rest);
        if start > 0 {
            return hand_out(start, rest);
        }
    }
    let length = rest.len().min(MARK - *held);
    *held += length;
    *rest = &rest[length..];
    if *held == MARK {
        Part::End
    } else {
        Part::Missing
    }
}

fn count_skipped(mark: &Id, held: usize, rest: &[u8]) -> usize {
    let fits = |skipped: &usize| {
        let kept = held - skipped;
        mark[*skipped..held] == mark[..kept] && agree(&mark[kept..], rest)
    };
    (0..held).find(fits).unwrap_or(held)
}

fn find_mark(mark: &Id, rest: &[u8]) -> usize {
    let mut starts = (0..rest.len()).filter(|start| rest[*start] == mark[0]);
    let start = starts.find(|start| agree(mark, &rest[*start..]));
    start.unwrap_or(rest.len())
}

fn agree(one: &[u8], other: &[u8]) -> bool {
    one.iter().zip(other).all(|(one, other)| one == other)
}

impl Place {
    pub fn new(offset: u64) -> Place {
        Place {
            offset,
            whole: offset,
            in_multi: false,
        }
    }

    pub fn take(&mut self, request: &[Key]) -> Outcome<Option<u64>> {
        let name = request.first().ok_or(BAD_REQUEST)?;
        let before = self.offset;
        self.offset += measure(request);
        if name.eq_ignore_ascii_case(b"MULTI") {
            self.in_multi = true;
        } else if name.eq_ignore_ascii_case(b"EXEC") {
            self.in_multi = false;
        }
        if !self.in_multi {
            self.whole = self.offset;
        }
        Ok(asks_offset(request).then_some(before))
    }

    pub fn whole(&self) -> u64 {
        self.whole
    }
}

pub fn measure(request: &[Key]) -> u64 {
    let head = |count: usize| count.checked_ilog10().unwrap_or(0) as usize + b"*0\r\n".len();
    let parts = request.iter().map(|part| head(part.len()) + part.len() + 2);
    (head(request.len()) + parts.sum::<usize>()) as u64
}

fn asks_offset(request: &[Key]) -> bool {
    matches!(request, [name, word, _] if name.eq_ignore_ascii_case(b"REPLCONF")
        && word.eq_ignore_ascii_case(b"GETACK"))
}
