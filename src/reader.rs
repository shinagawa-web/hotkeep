use std::cell::Cell;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};

use tokio::io::{AsyncBufRead, AsyncRead, ReadBuf};
use tokio::net::tcp::ReadHalf;

use crate::clients::{FREE, Listed, RECEIVED, UNREAD};
use crate::counts::Input;

const ROOM: usize = 8192;

type Room = Box<[u8; ROOM]>;

thread_local! {
    static SPARE: Cell<Option<Room>> = const { Cell::new(None) };
}

pub struct Reader<'a> {
    input: Input<'a>,
    room: Option<Room>,
    start: usize,
    end: usize,
    received: usize,
    done: usize,
    listed: Arc<Listed>,
}

impl<'a> Reader<'a> {
    pub fn new(input: ReadHalf<'a>, listed: Arc<Listed>) -> Reader<'a> {
        Reader {
            input: Input::new(input),
            room: None,
            start: 0,
            end: 0,
            received: 0,
            done: 0,
            listed,
        }
    }

    pub fn socket(&self) -> &ReadHalf<'a> {
        &self.input
    }

    pub fn buffer(&self) -> &[u8] {
        let room = self.room.as_deref().map_or(&[][..], |room| room);
        &room[self.start..self.end]
    }

    pub fn skip(&mut self, length: usize) {
        self.start += length;
        if self.start == self.end {
            self.leave_room();
        }
    }

    pub fn start_request(&mut self) {
        self.done = self.received - self.buffer().len();
        self.note_unread();
    }

    fn note_unread(&self) {
        let free = self.room.as_ref().map_or(0, |room| room.len());
        self.listed.note(UNREAD, self.received - self.done);
        self.listed.note(FREE, free - self.buffer().len());
    }

    fn note_received(&mut self, length: usize) {
        self.received += length;
        self.listed.note(RECEIVED, self.received);
        self.note_unread();
    }

    fn leave_room(&mut self) {
        (self.start, self.end) = (0, 0);
        if let Some(room) = self.room.take() {
            SPARE.set(Some(room));
        }
    }

    fn fill(&mut self, context: &mut Context) -> Poll<io::Result<()>> {
        let mut room = SPARE.take().unwrap_or_else(|| Box::new([0; ROOM]));
        let mut buffer = ReadBuf::new(&mut room[..]);
        let read = Pin::new(&mut self.input).poll_read(context, &mut buffer);
        self.end = buffer.filled().len();
        self.room = Some(room);
        if self.end == 0 {
            self.leave_room();
        }
        self.note_received(self.end);
        read
    }
}

impl AsyncRead for Reader<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context,
        buffer: &mut ReadBuf,
    ) -> Poll<io::Result<()>> {
        if self.room.is_none() && buffer.remaining() >= ROOM {
            let before = buffer.filled().len();
            let read = Pin::new(&mut self.input).poll_read(context, buffer);
            self.note_received(buffer.filled().len() - before);
            self.listed.note(FREE, buffer.remaining());
            return read;
        }
        let filled = ready!(self.as_mut().poll_fill_buf(context))?;
        let length = filled.len().min(buffer.remaining());
        buffer.put_slice(&filled[..length]);
        self.skip(length);
        Poll::Ready(Ok(()))
    }
}

impl AsyncBufRead for Reader<'_> {
    fn poll_fill_buf(self: Pin<&mut Self>, context: &mut Context) -> Poll<io::Result<&[u8]>> {
        let reader = self.get_mut();
        if reader.room.is_none() {
            ready!(reader.fill(context))?;
        }
        Poll::Ready(Ok(reader.buffer()))
    }

    fn consume(self: Pin<&mut Self>, length: usize) {
        self.get_mut().skip(length);
    }
}
