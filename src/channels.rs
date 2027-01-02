use std::collections::{BTreeMap, BTreeSet};
use std::future::poll_fn;
use std::io::Write;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::Poll;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::AbortHandle;

use crate::clients::{Client, Listed, MONITOR, NAMES_MEMORY, Queued, TRACKING, is_first_end};
use crate::counts::{self, TOO_SLOW};
use crate::measures::{self, MONITORED, change_flag, hold};
use crate::slots::find_slot;
use crate::{
    ERROR_LIMIT, Key, REPLIES_LIMIT, bulk, bulks, limits, missing, scan, shorten, slot_stats,
};

const MESSAGE_MEMORY: usize = 64;
const SHARDED: usize = 2;
const ENDED: u8 = b'-';
pub const TOLD: u8 = b'k';
pub const FORWARDED: u8 = b'f';
pub const LOST: u8 = b'l';
const IN_PUSH: &[u8] = b">2\r\n$10\r\ninvalidate\r\n";
const IN_CHANNEL: &[u8] = b"*3\r\n$7\r\nmessage\r\n$20\r\n__redis__:invalidate\r\n";

type Message = Arc<Vec<u8>>;
type Names = BTreeMap<Key, BTreeMap<u64, Arc<Subscriber>>>;

static CHANNELS: Mutex<[Names; 3]> = Mutex::new([const { BTreeMap::new() }; 3]);

static MONITORS: Mutex<BTreeMap<u64, Arc<Subscriber>>> = Mutex::new(BTreeMap::new());

/// The way to a client, and the other end while the client has not taken it.
#[derive(Default)]
pub struct Inbox {
    subscriber: Option<Arc<Subscriber>>,
    offered: Option<UnboundedReceiver<Message>>,
}

struct Subscriber {
    queue: UnboundedSender<Message>,
    waiting: Arc<Queued>,
    is_named: AtomicBool,
    task: Arc<OnceLock<AbortHandle>>,
}

pub struct Subscriptions {
    id: u64,
    client: Arc<Listed>,
    subscriber: Arc<Subscriber>,
    queue: UnboundedReceiver<Message>,
    names: [BTreeSet<Key>; 3],
    memory: usize,
}

impl Subscriber {
    fn send(&self, message: &Message) {
        let length = message.len() + MESSAGE_MEMORY;
        let [count, memory, _] = &*self.waiting;
        count.fetch_add(1, Relaxed);
        let classes = [limits::NORMAL, limits::LISTENING];
        let class = classes[usize::from(self.is_named.load(Relaxed))];
        if memory.fetch_add(length, Relaxed) > limits::most_waiting(class) {
            counts::add(TOO_SLOW, is_first_end(&self.waiting).into());
            self.task.get().inspect(|task| task.abort());
        } else {
            let _ = self.queue.send(message.clone());
        }
    }
}

impl Inbox {
    fn open(&mut self, client: &Listed) -> Arc<Subscriber> {
        let (sender, queue) = match &self.subscriber {
            Some(subscriber) => return subscriber.clone(),
            None => unbounded_channel(),
        };
        let subscriber = Arc::new(Subscriber {
            queue: sender,
            waiting: Arc::default(),
            is_named: AtomicBool::new(false),
            task: client.task.clone(),
        });
        client.note_messages(&subscriber.waiting);
        self.offered = Some(queue);
        self.subscriber = Some(subscriber.clone());
        subscriber
    }
}

impl Subscriptions {
    fn new(client: &Client) -> Box<Subscriptions> {
        let mut inbox = hold(&client.listed.inbox);
        let subscriber = inbox.open(&client.listed);
        let queue = inbox.offered.take();
        client.listed.offer(false);
        Box::new(Subscriptions {
            id: client.id,
            client: client.listed.clone(),
            subscriber,
            queue: queue.unwrap_or(unbounded_channel().1),
            names: Default::default(),
            memory: 0,
        })
    }

    fn count(&self, group: usize) -> usize {
        let [names, patterns, sharded] = self.names.each_ref().map(BTreeSet::len);
        if group == SHARDED {
            sharded
        } else {
            names + patterns
        }
    }

    fn has_names(&self) -> bool {
        self.names.iter().any(|names| !names.is_empty())
    }

    // No message comes between the check and the end, as senders hold the inbox too.
    fn is_over(&self) -> bool {
        if self.has_names() || self.client.has(TRACKING) {
            return false;
        }
        let mut inbox = hold(&self.client.inbox);
        let is_over = self.queue.is_empty();
        if is_over {
            *inbox = Inbox::default();
        }
        is_over
    }

    fn join(&mut self, group: usize, name: &Key) -> Option<()> {
        if self.names[group].insert(name.clone()) {
            self.memory += find_memory(name);
            self.subscriber.is_named.store(true, Relaxed);
            let mut channels = CHANNELS.lock().ok()?;
            let subscribers = channels[group].entry(name.clone()).or_default();
            subscribers.insert(self.id, self.subscriber.clone());
        }
        Some(())
    }

    fn leave(&mut self, group: usize, name: &Key) -> Option<()> {
        if self.names[group].remove(name) {
            self.memory -= find_memory(name);
            self.subscriber.is_named.store(self.has_names(), Relaxed);
            let mut channels = CHANNELS.lock().ok()?;
            let subscribers = channels[group].get_mut(name)?;
            subscribers.remove(&self.id);
            if subscribers.is_empty() {
                channels[group].remove(name);
            }
        }
        Some(())
    }

    fn end(&mut self, name: &[u8], protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
        let name = self.names[SHARDED].get(name)?.clone();
        self.leave(SHARDED, &name)?;
        let count = self.count(SHARDED);
        confirm(b"sunsubscribe", Some(&name), count, protocol, replies)
    }

    fn write(
        &mut self,
        message: &Message,
        protocol: i64,
        misses_lines: bool,
        replies: &mut Vec<u8>,
    ) {
        let length = message.len() + MESSAGE_MEMORY;
        let [count, memory, _] = &*self.subscriber.waiting;
        count.fetch_sub(1, Relaxed);
        memory.fetch_sub(length, Relaxed);
        if let [ENDED, name @ ..] = &message[..] {
            self.end(name, protocol, replies);
            return;
        }
        if message.first() == Some(&b'+') {
            replies.extend(&message[..message.len() * usize::from(!misses_lines)]);
            return;
        }
        if let [kind @ (TOLD | FORWARDED | LOST), text @ ..] = &message[..] {
            self.write_told(*kind, text, protocol, replies);
            return;
        }
        replies.push(start(protocol));
        replies.extend(&**message);
    }

    fn write_told(&self, kind: u8, text: &[u8], protocol: i64, replies: &mut Vec<u8>) {
        if kind == LOST {
            if protocol == 3 {
                replies.extend(b">2\r\n$21\r\ntracking-redir-broken\r\n:");
                replies.extend(text);
                replies.extend(b"\r\n");
            }
            return;
        }
        if protocol == 3 {
            replies.extend(IN_PUSH);
        } else if kind == FORWARDED && self.has_names() {
            replies.extend(IN_CHANNEL);
        } else {
            return;
        }
        if text.is_empty() {
            missing(protocol, replies);
        } else {
            replies.extend(text);
        }
    }
}

impl Drop for Subscriptions {
    fn drop(&mut self) {
        let mut inbox = hold(&self.client.inbox);
        let own = inbox.subscriber.as_ref();
        if own.is_some_and(|own| Arc::ptr_eq(own, &self.subscriber)) {
            *inbox = Inbox::default();
        }
        drop(inbox);
        let mut monitors = hold(&MONITORS);
        monitors.remove(&self.id);
        change_flag(MONITORED, !monitors.is_empty());
        drop(monitors);
        for group in 0..self.names.len() {
            for name in self.names[group].clone() {
                self.leave(group, &name);
            }
        }
    }
}

impl Client {
    pub fn only_listens(&self) -> bool {
        let subscriptions = self.subscriptions.as_ref();
        self.protocol == 2 && subscriptions.is_some_and(|all| all.has_names())
    }

    pub fn take_offer(&mut self) {
        if self.listed.is_offered() {
            open(self);
        }
    }

    pub fn take_messages(&mut self, limit: usize, replies: &mut Vec<u8>) {
        self.take_offer();
        let misses_lines = self.misses_lines();
        if let Some(subscriptions) = &mut self.subscriptions {
            while replies.len() < limit
                && let Ok(message) = subscriptions.queue.try_recv()
            {
                subscriptions.write(&message, self.protocol, misses_lines, replies);
            }
            let counts = subscriptions.names.each_ref().map(BTreeSet::len);
            self.listed.note_subscriptions(counts);
            self.listed.note(NAMES_MEMORY, subscriptions.memory);
            if !self.is_monitor && subscriptions.is_over() {
                self.subscriptions = None;
            }
        }
    }

    pub async fn finish_or_take_messages<T>(
        &mut self,
        mut work: Pin<&mut impl Future<Output = T>>,
        replies: &mut Vec<u8>,
    ) -> Option<T> {
        let misses_lines = self.misses_lines();
        poll_fn(|context| {
            self.take_offer();
            if let Some(subscriptions) = &mut self.subscriptions
                && let Poll::Ready(Some(message)) = subscriptions.queue.poll_recv(context)
            {
                subscriptions.write(&message, self.protocol, misses_lines, replies);
                self.take_messages(REPLIES_LIMIT, replies);
                return Poll::Ready(None);
            }
            work.as_mut().poll(context).map(Some)
        })
        .await
    }
}

fn find_memory(name: &Key) -> usize {
    name.len() + size_of::<Key>()
}

pub fn open(client: &mut Client) {
    if client.subscriptions.is_none() {
        client.subscriptions = Some(Subscriptions::new(client));
    }
}

pub fn send_to(client: &Listed, kind: u8, text: &[u8]) {
    let message = Arc::new([&[kind], text].concat());
    let mut inbox = hold(&client.inbox);
    inbox.open(client).send(&message);
    if inbox.offered.is_some() {
        client.offer(true);
        drop(inbox);
        client.wake();
    }
}

fn start(protocol: i64) -> u8 {
    if protocol == 3 { b'>' } else { b'*' }
}

pub fn start_monitor(client: &mut Client) {
    let mut subscriptions = client.subscriptions.take();
    let all = subscriptions.get_or_insert_with(|| Subscriptions::new(client));
    let mut monitors = hold(&MONITORS);
    monitors.insert(all.id, all.subscriber.clone());
    change_flag(MONITORED, true);
    client.subscriptions = subscriptions;
    client.is_monitor = true;
    client.listed.set(MONITOR, true);
}

pub fn tell_monitors(line: Vec<u8>) {
    let line = Arc::new(line);
    hold(&MONITORS).values().for_each(|one| one.send(&line));
}

pub fn change(
    name: &[u8],
    names: &[Key],
    client: &mut Client,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let (group, joins) = match name {
        b"SUBSCRIBE" => (0, true),
        b"PSUBSCRIBE" => (1, true),
        b"SSUBSCRIBE" => (SHARDED, true),
        b"UNSUBSCRIBE" => (0, false),
        b"SUNSUBSCRIBE" => (SHARDED, false),
        _ => (1, false),
    };
    let mut subscriptions = client.subscriptions.take();
    let all = subscriptions.get_or_insert_with(|| Subscriptions::new(client));
    let mut names = names.iter().map(Some).collect::<Vec<_>>();
    let mut current = BTreeSet::new();
    if names.is_empty() {
        current.clone_from(&all.names[group]);
        names.extend(current.iter().map(Some));
    }
    if names.is_empty() {
        names.push(None);
    }
    let kind = name.to_ascii_lowercase();
    let start = replies.len();
    for name in names {
        match name {
            Some(name) if joins => all.join(group, name)?,
            Some(name) => all.leave(group, name)?,
            None => {}
        }
        confirm(&kind, name, all.count(group), client.protocol, replies)?;
    }
    client
        .listed
        .note_subscriptions(all.names.each_ref().map(BTreeSet::len));
    client.listed.note(NAMES_MEMORY, all.memory);
    client.subscriptions = subscriptions;
    client.keep_pushed(&replies[start..]);
    Some(())
}

fn confirm(
    kind: &[u8],
    name: Option<&Key>,
    count: usize,
    protocol: i64,
    replies: &mut Vec<u8>,
) -> Option<()> {
    replies.push(start(protocol));
    replies.extend(b"3\r\n");
    bulk(kind, replies)?;
    match name {
        Some(name) => bulk(name, replies)?,
        None => missing(protocol, replies),
    }
    write!(replies, ":{count}\r\n").ok()
}

pub fn end_sharded(slots: &BTreeSet<usize>) -> Option<()> {
    let channels = CHANNELS.lock().ok()?;
    let sharded = channels[SHARDED].iter();
    for (name, subscribers) in sharded.filter(|(name, _)| slots.contains(&find_slot(name))) {
        let message = Arc::new([&[ENDED], &name[..]].concat());
        subscribers.values().for_each(|one| one.send(&message));
    }
    Some(())
}

fn build(words: &[&[u8]]) -> Option<Message> {
    let mut message = Vec::new();
    bulks('*', words.len(), words.iter(), &mut message)?;
    message.remove(0);
    Some(Arc::new(message))
}

fn matches(pattern: &[u8], channel: &[u8]) -> bool {
    scan::matches(pattern, channel) && (pattern != b"*" || !channel.is_empty())
}

pub fn publish(channel: &[u8], text: &[u8], replies: &mut Vec<u8>) -> Option<()> {
    let mut receivers = 0;
    let channels = CHANNELS.lock().ok()?;
    let [names, patterns, _] = &*channels;
    if let Some(subscribers) = names.get(channel) {
        let message = build(&[b"message", channel, text])?;
        subscribers.values().for_each(|one| one.send(&message));
        receivers += subscribers.len();
    }
    for (pattern, subscribers) in patterns {
        if matches(pattern, channel) {
            let message = build(&[b"pmessage", pattern, channel, text])?;
            subscribers.values().for_each(|one| one.send(&message));
            receivers += subscribers.len();
        }
    }
    write!(replies, ":{receivers}\r\n").ok()
}

pub fn publish_sharded(channel: &[u8], text: &[u8], replies: &mut Vec<u8>) -> Option<()> {
    let channels = CHANNELS.lock().ok()?;
    let subscribers = channels[SHARDED].get(channel);
    if let Some(subscribers) = subscribers {
        let message = build(&[b"smessage", channel, text])?;
        subscribers.values().for_each(|one| one.send(&message));
        if measures::counts_slots() {
            let length = (message.len() + 1) * subscribers.len();
            slot_stats::add(slot_stats::SENT, find_slot(channel), length as u64);
        }
    }
    let receivers = subscribers.map_or(0, BTreeMap::len);
    write!(replies, ":{receivers}\r\n").ok()
}

/// The clients that listen to a channel or a pattern for which the check is true.
pub fn find_listeners(is_found: impl Fn(&[u8], bool) -> bool) -> BTreeSet<u64> {
    let channels = hold(&CHANNELS);
    let groups = channels.iter().enumerate();
    let names = groups.flat_map(|(group, names)| names.iter().map(move |name| (group, name)));
    let found = names.filter(|(group, (name, _))| is_found(name, *group == 1));
    found
        .flat_map(|(_, (_, one))| one.keys().copied())
        .collect()
}

pub fn count() -> [usize; 3] {
    hold(&CHANNELS).each_ref().map(BTreeMap::len)
}

pub fn describe(request: &[Key], replies: &mut Vec<u8>) -> Option<()> {
    let channels = CHANNELS.lock().ok()?;
    let [names, patterns, sharded] = &*channels;
    let subcommand = request[1].to_ascii_uppercase();
    let names = match &*subcommand {
        b"SHARDCHANNELS" | b"SHARDNUMSUB" => sharded,
        _ => names,
    };
    match (&*subcommand, &request[2..]) {
        (b"NUMPAT", _) => write!(replies, ":{}\r\n", patterns.len()).ok(),
        (b"NUMSUB" | b"SHARDNUMSUB", wanted) => {
            write!(replies, "*{}\r\n", wanted.len() * 2).ok()?;
            for name in wanted {
                bulk(name, replies)?;
                let count = names.get(name).map_or(0, BTreeMap::len);
                write!(replies, ":{count}\r\n").ok()?;
            }
            Some(())
        }
        (_, words @ ([] | [_])) => {
            let is_wanted = |name: &&Key| words.iter().all(|word| matches(word, name));
            let found: Vec<_> = names.keys().filter(is_wanted).collect();
            bulks('*', found.len(), found.iter(), replies)
        }
        _ => {
            replies.extend(b"-ERR unknown subcommand or wrong number of arguments for '");
            replies.extend(shorten(&request[1], ERROR_LIMIT));
            replies.extend(b"'. Try PUBSUB HELP.\r\n");
            Some(())
        }
    }
}

pub fn refuse(name: &[u8], request: &[Key], replies: &mut Vec<u8>) {
    let mut shown = name.to_ascii_lowercase();
    let has_subcommands = matches!(
        name,
        b"ACL" | b"CLIENT" | b"COMMAND" | b"CONFIG" | b"MEMORY" | b"OBJECT" | b"PUBSUB"
    );
    if has_subcommands && let Some(subcommand) = request.get(1) {
        shown.push(b'|');
        shown.extend(subcommand.to_ascii_lowercase());
    }
    let start: &[u8] = match name {
        b"EXEC" => b"-EXECABORT Transaction discarded because of: ",
        _ => b"-ERR ",
    };
    replies.extend(start);
    replies.extend(b"Can't execute '");
    replies.extend(shown);
    replies.extend(
        b"': only (P|S)SUBSCRIBE / (P|S)UNSUBSCRIBE / PING / QUIT / RESET \
          are allowed in this context\r\n",
    );
}
