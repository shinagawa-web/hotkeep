use std::ffi::CStr;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use tikv_jemalloc_ctl::{stats, stats_print};

use self::Figure::{Bytes, Database, Part};
use crate::{
    DATA, ENTRY_MEMORY, EXPIRY_MEMORY, backlog, bulk, clients, counts, database_count, functions,
    scripts, show_text, write_integer,
};

const SMALL: usize = 5 << 20;
const MANY_BYTES: isize = 10 << 20;
const MANY_SCRIPTS: usize = 1000;
const LARGE_CLIENT: usize = 200 << 10;
const LARGE_REPLICAS: usize = 10 << 20;
const PER_DATABASE: usize = 2;
const PURGE: &CStr = c"arena.4096.purge";
const PURGED: [&[u8]; 2] = [b"+OK\r\n", b"-ERR Error purging dirty pages\r\n"];
const EMPTY: &str = "Hi Sam, this instance is empty or is using very little memory, my issues \
    detector can't be used in these conditions. Please, leave for your mission on Earth and fill \
    it with some data. The new Sam and I will be back to our programming as soon as I finished \
    rebooting.\n";
const HEALTHY: &str = "Hi Sam, I can't find any memory issue in your instance. I can only account \
    for what occurs on this base.\n";
const ISSUES: &str = "Sam, I detected a few issues in this hotkeep instance memory implants:\n\n";
const ADVICE: &str = "I'm here to keep you safe, Sam. I want to help you.\n";

static AT_START: AtomicUsize = AtomicUsize::new(0);

enum Figure {
    Bytes(&'static str, isize),
    Part(&'static str, f64),
    Database(usize, [usize; 2]),
}

struct Figures {
    used: usize,
    peak: usize,
    resident: usize,
    active: usize,
    mapped: usize,
    backlog: usize,
    clients: [usize; 2],
    scripts: [usize; 2],
    functions: usize,
    databases: Vec<(usize, [usize; 2])>,
}

pub fn note_start() {
    let used = counts::measure_memory().map(|memory| memory.used);
    AT_START.store(used.unwrap_or_default(), Relaxed);
}

fn divide(one: usize, other: usize) -> f64 {
    one as f64 / other.max(1) as f64
}

fn subtract(one: usize, other: usize) -> isize {
    one as isize - other as isize
}

impl Figures {
    fn measure() -> Option<Figures> {
        let memory = counts::measure_memory()?;
        let opened = (0..database_count()).filter(|database| DATA[*database].get().is_some());
        let counted = opened.map(|database| (database, counts::count_keys(database)));
        let [_, _, functions] = functions::count_known()?;
        Some(Figures {
            used: memory.used,
            peak: memory.peak,
            resident: memory.resident,
            active: stats::active::read().ok()?,
            mapped: stats::resident::read().ok()?,
            backlog: backlog::memory(),
            clients: clients::memory(),
            scripts: scripts::count_known()?,
            functions,
            databases: counted.collect(),
        })
    }

    fn list(&self) -> Vec<Figure> {
        let start = AT_START.load(Relaxed);
        let [clients, replicas] = self.clients;
        let [_, scripts] = self.scripts;
        let keys = self.databases.iter().map(|(_, [keys, _])| keys).sum();
        let of_databases = self.databases.iter().map(|(database, [keys, ending])| {
            let sizes = [keys * ENTRY_MEMORY, ending * EXPIRY_MEMORY];
            (*database, sizes)
        });
        let for_keys = of_databases.clone().flat_map(|(_, sizes)| sizes);
        let other = start + self.backlog + replicas + clients + scripts + self.functions;
        let overhead = other + for_keys.sum::<usize>();
        let held = self.used.saturating_sub(overhead);
        let grown = self.used.saturating_sub(start);
        let bytes = |name, size: usize| Bytes(name, size as isize);
        let mut figures = vec![
            bytes("peak.allocated", self.peak),
            bytes("total.allocated", self.used),
            bytes("startup.allocated", start),
            bytes("replication.backlog", self.backlog),
            bytes("replicas.repl.buffer", 0),
            bytes("clients.slaves", replicas),
            bytes("clients.normal", clients),
            bytes("cluster.links", 0),
            bytes("cluster.slot_import", 0),
            bytes("cluster.slot_export", 0),
            bytes("aof.buffer", 0),
            bytes("lua.caches", scripts),
            bytes("functions.caches", self.functions),
        ];
        figures.extend(of_databases.map(|(database, sizes)| Database(database, sizes)));
        figures.extend([
            bytes("overhead.db.hashtable.lut", 0),
            bytes("overhead.db.hashtable.rehashing", 0),
            bytes("overhead.total", overhead),
            bytes("db.dict.rehashing.count", 0),
            bytes("keys.count", keys),
            bytes(
                "keys.bytes-per-key",
                grown / keys.max(1) * usize::from(keys > 0),
            ),
            bytes("dataset.bytes", held),
            Part("dataset.percentage", 100.0 * divide(held, grown)),
            Part("peak.percentage", 100.0 * divide(self.used, self.peak)),
            bytes("allocator.allocated", self.used),
            bytes("allocator.active", self.active),
            bytes("allocator.resident", self.mapped),
            bytes("allocator.muzzy", 0),
            Part(
                "allocator-fragmentation.ratio",
                divide(self.active, self.used),
            ),
            Bytes(
                "allocator-fragmentation.bytes",
                subtract(self.active, self.used),
            ),
            Part("allocator-rss.ratio", divide(self.mapped, self.active)),
            Bytes("allocator-rss.bytes", subtract(self.mapped, self.active)),
            Part("rss-overhead.ratio", divide(self.resident, self.mapped)),
            Bytes("rss-overhead.bytes", subtract(self.resident, self.mapped)),
            Part("fragmentation", divide(self.resident, self.used)),
            Bytes("fragmentation.bytes", subtract(self.resident, self.used)),
        ]);
        figures
    }

    fn find_issues(&self) -> String {
        if self.used < SMALL {
            return EMPTY.into();
        }
        let exceeds =
            |one, other, most: f64| divide(one, other) > most && subtract(one, other) > MANY_BYTES;
        let [clients, replicas] = self.clients;
        let [scripts, _] = self.scripts;
        let issues = [
            (
                divide(self.peak, self.used) > 1.5,
                "Peak memory: in the past this instance used more than 150% of the memory that it \
                 uses now. The allocator keeps some of it for later, so the resident memory can \
                 be larger than expected. This is harmless, and new data takes that memory \
                 first. To give it back now, try the MEMORY PURGE command.",
            ),
            (
                exceeds(self.resident, self.used, 1.4),
                "High total RSS: the process holds more than 1.4 times the memory that is in \
                 use. A large peak is the usual cause, see above. If there was none, the values \
                 that come and go leave gaps in the memory.",
            ),
            (
                exceeds(self.active, self.used, 1.1),
                "High allocator fragmentation: the pages in use are more than 1.1 times as large \
                 as what they hold. A large peak or values of changing sizes are the usual cause.",
            ),
            (
                exceeds(self.mapped, self.active, 1.1),
                "High allocator RSS overhead: the allocator holds more than 1.1 times the pages \
                 that it uses. To give them back, try the MEMORY PURGE command.",
            ),
            (
                exceeds(self.resident, self.mapped, 1.1),
                "High process RSS overhead: the process holds more than 1.1 times the memory of \
                 the allocator. Lua scripts are the usual cause.",
            ),
            (
                replicas > LARGE_REPLICAS,
                "Big replica buffers: the replicas take more than 10 MB. They may be too slow to \
                 read what this instance sends, or the network between them may be.",
            ),
            (
                clients / clients::count().max(1) > LARGE_CLIENT,
                "Big client buffers: the clients take more than 200 KB each on average. CLIENT \
                 LIST shows which ones, for example those that do not read their messages.",
            ),
            (
                scripts > MANY_SCRIPTS,
                "Many scripts: more than 1000 scripts are kept. Pass what changes as arguments \
                 instead of writing it into the script, and use SCRIPT FLUSH to forget them.",
            ),
        ];
        let found = issues.iter().filter(|(is_found, _)| *is_found);
        let found: String = found.map(|(_, text)| format!(" * {text}\n\n")).collect();
        let told = format!("{ISSUES}{found}{ADVICE}");
        [told, HEALTHY.into()][usize::from(found.is_empty())].clone()
    }
}

fn show_part(part: f64, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    if protocol == 3 {
        replies.extend(format!(",{part}\r\n").into_bytes());
        return Some(());
    }
    bulk(part.to_string().as_bytes(), replies)
}

fn show_figures(figures: &[Figure], protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let (sign, size) = [(b'*', 2), (b'%', 1)][usize::from(protocol == 3)];
    write_integer(sign, (figures.len() * size) as i64, replies);
    for figure in figures {
        match figure {
            Bytes(name, size) => {
                bulk(name.as_bytes(), replies)?;
                write_integer(b':', *size as i64, replies);
            }
            Part(name, part) => {
                bulk(name.as_bytes(), replies)?;
                show_part(*part, protocol, replies)?;
            }
            Database(database, sizes) => {
                bulk(format!("db.{database}").as_bytes(), replies)?;
                write_integer(sign, (PER_DATABASE * size) as i64, replies);
                for (kind, size) in ["main", "expires"].iter().zip(sizes) {
                    bulk(format!("overhead.hashtable.{kind}").as_bytes(), replies)?;
                    write_integer(b':', *size as i64, replies);
                }
            }
        }
    }
    Some(())
}

fn purge() -> &'static [u8] {
    // The number stands for all arenas. The call takes no value and gives none.
    let code = unsafe {
        tikv_jemalloc_sys::mallctl(PURGE.as_ptr(), null_mut(), null_mut(), null_mut(), 0)
    };
    PURGED[usize::from(code != 0)]
}

pub fn run(subcommand: &[u8], protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    match subcommand {
        b"STATS" => show_figures(&Figures::measure()?.list(), protocol, replies),
        b"DOCTOR" => show_text(&Figures::measure()?.find_issues(), protocol, replies),
        b"PURGE" => {
            replies.extend(purge());
            Some(())
        }
        _ => {
            let mut text = Vec::new();
            stats_print::stats_print(&mut text, stats_print::Options::default()).ok()?;
            show_text(&String::from_utf8_lossy(&text), protocol, replies)
        }
    }
}
