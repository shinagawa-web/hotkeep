use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};

use tokio::io::AsyncWrite;
use tokio::net::tcp::WriteHalf;

use crate::clients::{Listed, REPLICA, SENT, UNSENT};
use crate::counts::{self, TO_REPLICAS, WRITES};

pub struct Writer<'a> {
    output: WriteHalf<'a>,
    listed: Arc<Listed>,
    sent: usize,
    pub is_to_replica: bool,
}

impl<'a> Writer<'a> {
    pub fn new(output: WriteHalf<'a>, listed: Arc<Listed>) -> Writer<'a> {
        Writer {
            output,
            listed,
            sent: 0,
            is_to_replica: false,
        }
    }
}

impl AsyncWrite for Writer<'_> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.listed.note_replies(bytes.len());
        self.listed.check_reply(bytes.len())?;
        let written = Pin::new(&mut self.output).poll_write(context, bytes);
        if let Poll::Ready(Ok(length)) = written {
            self.sent += length;
            counts::add(WRITES, 1);
            if self.is_to_replica {
                counts::add(TO_REPLICAS, length as u64);
            }
            self.listed.note(SENT, self.sent);
        }
        let unsent = bytes.len() * usize::from(written.is_pending());
        self.listed.note(UNSENT, unsent);
        if unsent > 0 && self.listed.has(REPLICA) {
            self.listed.check_unsent(unsent)?;
        }
        written
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context) -> Poll<io::Result<()>> {
        Pin::new(&mut self.output).poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context) -> Poll<io::Result<()>> {
        ready!(self.as_mut().poll_flush(context))?;
        Pin::new(&mut self.output).poll_shutdown(context)
    }
}
