use std::ffi::{CStr, c_char};
use std::sync::LazyLock;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{env, mem, process};

use libc::{RUSAGE_SELF, getrusage, timeval, uname};

use crate::counts::{self, shorten_size};
use crate::{
    DATA, Key, MEMORY_LIMIT, POLICY, POLICY_NAMES, REDIS_VERSION, VALKEY_VERSION, blocking, calls,
    channels, clients, cluster, config_file, counted, database_count, ending, functions, limits,
    listening, memory_reports, mode, pause, refusals, replicas, saving, scripts, show_text,
    tracking, zone,
};

const NO_TIME: &str = "0.000000";
const DAY: u64 = 24 * 60 * 60;
const GROUPS: [&[u8]; 3] = [b"all", b"everything", b"default"];
const CERTIFICATES: [(&str, &str); 4] = [
    (
        "tls_server_cert_serial",
        "tls_server_cert_expires_in_seconds",
    ),
    (
        "tls_server_alt_cert_serial",
        "tls_server_alt_cert_expires_in_seconds",
    ),
    (
        "tls_client_cert_serial",
        "tls_client_cert_expires_in_seconds",
    ),
    ("tls_ca_cert_serial", "tls_ca_cert_expires_in_seconds"),
];
const NOT_IN_DEFAULT: [&[u8]; 4] = [b"commandstats", b"latencystats", b"tls", b"cluster_info"];

static RUN_ID: LazyLock<String> = LazyLock::new(|| cluster::new_id().to_string());
static PROGRAM: LazyLock<String> = LazyLock::new(find_program);
static SYSTEM: LazyLock<String> = LazyLock::new(describe_system);

type Describe = fn(bool) -> Option<String>;

const SECTIONS: [(&[u8], Describe); 14] = [
    (b"server", |_| describe_server()),
    (b"tls", |_| describe_certificates()),
    (b"clients", |_| describe_clients()),
    (b"memory", |_| describe_memory()),
    (b"persistence", |_| Some(saving::describe())),
    (b"stats", |_| describe_stats()),
    (b"replication", |_| replicas::describe()),
    (b"cpu", |_| describe_processor()),
    (b"commandstats", |_| calls::describe_commands()),
    (b"errorstats", |_| calls::describe_errors()),
    (b"latencystats", |_| calls::describe_times()),
    (b"cluster", |_| describe_cluster()),
    (b"cluster_info", |_| describe_details()),
    (b"keyspace", describe_keyspace),
];

fn write_section(title: &str, fields: &[(&str, String)]) -> Option<String> {
    let lines = fields.iter();
    let lines = lines.flat_map(|(name, value)| [*name, ":", value, "\r\n"]);
    Some(["# ", title, "\r\n"].into_iter().chain(lines).collect())
}

fn read_text(text: &[c_char]) -> String {
    let text = unsafe { CStr::from_ptr(text.as_ptr()) };
    text.to_string_lossy().into()
}

fn find_program() -> String {
    let path = env::current_exe().unwrap_or_default();
    path.to_string_lossy().into()
}

fn describe_system() -> String {
    let mut system = unsafe { mem::zeroed() };
    unsafe { uname(&mut system) };
    let words = [&system.sysname, &system.release, &system.machine];
    words.map(|word| read_text(word)).join(" ")
}

fn describe_server() -> Option<String> {
    let time = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    let seconds = counts::STARTED.elapsed().as_secs();
    let fields = [
        ("redis_version", REDIS_VERSION.into()),
        ("redis_git_sha1", "00000000".into()),
        ("valkey_version", VALKEY_VERSION.into()),
        ("hotkeep_version", env!("CARGO_PKG_VERSION").into()),
        ("server_mode", mode().into()),
        ("os", SYSTEM.clone()),
        ("arch_bits", usize::BITS.to_string()),
        ("multiplexing_api", "epoll".into()),
        ("process_id", process::id().to_string()),
        ("run_id", RUN_ID.clone()),
        ("tcp_port", replicas::PORT.load(Relaxed).to_string()),
        ("server_time_usec", time.as_micros().to_string()),
        ("executable", PROGRAM.clone()),
        ("config_file", config_file::show_path()),
        ("availability_zone", zone::show()),
        ("uptime_in_seconds", seconds.to_string()),
        ("uptime_in_days", (seconds / DAY).to_string()),
    ];
    let left = ending::time_left();
    let left = left.map(|left| format!("shutdown_in_milliseconds:{left}\r\n"));
    let text = write_section("Server", &fields)?;
    Some(text + &listening::describe() + &left.unwrap_or_default())
}

fn describe_certificates() -> Option<String> {
    let fields = CERTIFICATES.iter().flat_map(|(serial, seconds)| {
        let serial = (*serial, "none".to_string());
        [serial, (*seconds, "0".to_string())]
    });
    write_section("TLS", &fields.collect::<Vec<_>>())
}

fn describe_clients() -> Option<String> {
    let blocked = blocking::count() + pause::waiting();
    let [keys, for_groups] = blocking::awaited_keys();
    let [trackers, ..] = tracking::count();
    let [input, output] = clients::recent_largest();
    let [subscribers, watchers, watched] = clients::count_waiting();
    let fields = [
        ("connected_clients", clients::count().to_string()),
        (
            "connected_priority_clients",
            clients::count_preferred().to_string(),
        ),
        ("maxclients", limits::most_clients().to_string()),
        ("client_recent_max_input_buffer", input.to_string()),
        ("client_recent_max_output_buffer", output.to_string()),
        ("blocked_clients", blocked.to_string()),
        ("total_blocking_keys", keys.to_string()),
        ("total_blocking_keys_on_nokey", for_groups.to_string()),
        ("tracking_clients", trackers.to_string()),
        ("pubsub_clients", subscribers.to_string()),
        ("watching_clients", watchers.to_string()),
        ("total_watched_keys", watched.to_string()),
    ];
    write_section("Clients", &[&fields[..], &pause::describe()].concat())
}

fn describe_memory() -> Option<String> {
    let memory = counts::measure_memory()?;
    let more = memory_reports::describe(&memory)?;
    let limit = MEMORY_LIMIT.load(Relaxed);
    let freed = counts::totals()[counts::FREED_LARGE];
    let policy = POLICY_NAMES[usize::from(POLICY.load(Relaxed))];
    let ratio = memory.resident as f64 / memory.used as f64;
    // Only the data counts against the limit.
    let uncounted = memory.used.saturating_sub(counted());
    let fields = [
        ("used_memory", memory.used.to_string()),
        ("used_memory_human", shorten_size(memory.used)),
        ("used_memory_rss", memory.resident.to_string()),
        ("used_memory_rss_human", shorten_size(memory.resident)),
        ("used_memory_peak", memory.peak.to_string()),
        ("used_memory_peak_human", shorten_size(memory.peak)),
        ("maxmemory", limit.to_string()),
        ("maxmemory_human", shorten_size(limit)),
        ("maxmemory_policy", policy.into()),
        ("mem_not_counted_for_evict", uncounted.to_string()),
        ("mem_fragmentation_ratio", format!("{ratio:.2}")),
        ("lazyfree_pending_objects", "0".into()),
        ("lazyfreed_objects", freed.to_string()),
    ];
    write_section(
        "Memory",
        &[&fields[..], &more, &describe_scripts()?].concat(),
    )
}

fn describe_scripts() -> Option<[(&'static str, String); 13]> {
    let lua = scripts::lua_memory();
    let [cached, for_scripts] = scripts::count_known()?;
    let [libraries, functions, for_functions] = functions::count_known()?;
    let both = for_scripts + for_functions;
    Some([
        ("used_memory_lua", lua.to_string()),
        ("used_memory_vm_eval", lua.to_string()),
        ("used_memory_lua_human", shorten_size(lua)),
        ("used_memory_scripts_eval", for_scripts.to_string()),
        ("number_of_cached_scripts", cached.to_string()),
        ("number_of_functions", functions.to_string()),
        ("number_of_libraries", libraries.to_string()),
        ("used_memory_vm_functions", lua.to_string()),
        ("used_memory_vm_total", lua.to_string()),
        ("used_memory_vm_total_human", shorten_size(lua)),
        ("used_memory_functions", for_functions.to_string()),
        ("used_memory_scripts", both.to_string()),
        ("used_memory_scripts_human", shorten_size(both)),
    ])
}

fn describe_stats() -> Option<String> {
    let [
        hits,
        misses,
        evicted,
        expired,
        commands,
        connections,
        rejected,
        errors,
        received,
        sent,
        expired_fields,
        _,
        rejected_preferred,
        too_long,
        evicted_clients,
        reads,
        writes,
        whole_syncs,
        short_syncs,
        refused_syncs,
        too_slow,
        from_primary,
        to_replicas,
        unexpected,
        checked,
    ] = counts::totals().map(|total| total.to_string());
    let [channels, patterns, sharded] = channels::count().map(|count| count.to_string());
    let [_, read_keys, read_pairs, prefixes] = tracking::count().map(|count| count.to_string());
    let [rate, rates @ ..] = counts::rates();
    let rates = rates.map(|rate| format!("{:.2}", rate as f64 / 1024.0));
    let [input, output, primary_input, replica_output] = rates;
    let fields = [
        ("total_connections_received", connections),
        ("total_commands_processed", commands),
        ("instantaneous_ops_per_sec", rate.to_string()),
        ("instantaneous_input_kbps", input),
        ("instantaneous_output_kbps", output),
        ("total_net_input_bytes", received),
        ("total_net_output_bytes", sent),
        ("total_net_repl_input_bytes", from_primary),
        ("total_net_repl_output_bytes", to_replicas),
        ("instantaneous_input_repl_kbps", primary_input),
        ("instantaneous_output_repl_kbps", replica_output),
        ("total_reads_processed", reads),
        ("total_writes_processed", writes),
        ("io_threads_active", "0".into()),
        ("sync_full", whole_syncs),
        ("sync_partial_ok", short_syncs),
        ("sync_partial_err", refused_syncs),
        ("rejected_connections", rejected),
        ("rejected_priority_connections", rejected_preferred),
        ("expired_keys", expired),
        ("expired_fields", expired_fields),
        ("evicted_keys", evicted),
        ("evicted_clients", evicted_clients),
        ("client_query_buffer_limit_disconnections", too_long),
        ("client_output_buffer_limit_disconnections", too_slow),
        ("keyspace_hits", hits),
        ("keyspace_misses", misses),
        ("pubsub_channels", channels),
        ("pubsub_patterns", patterns),
        ("pubsubshard_channels", sharded),
        ("tracking_total_keys", read_keys),
        ("tracking_total_items", read_pairs),
        ("tracking_total_prefixes", prefixes),
        ("latest_fork_usec", saving::last_hold().to_string()),
        ("migrate_cached_sockets", "0".into()),
        ("unexpected_error_replies", unexpected),
        ("total_error_replies", errors),
        ("dump_payload_sanitizations", checked),
    ];
    let refused = refusals::describe();
    let refused = refused.iter();
    let refused = refused.map(|(name, count)| (name.as_str(), count.clone()));
    let fields: Vec<_> = fields.into_iter().chain(refused).collect();
    write_section("Stats", &fields)
}

fn show_time(time: timeval) -> String {
    format!("{}.{:06}", time.tv_sec, time.tv_usec)
}

fn show_active_time() -> String {
    let workers = scripts::WORKERS.get().into_iter().flatten();
    let times = workers.map(|worker| worker.metrics().worker_total_busy_duration(0));
    let time = times.sum::<Duration>();
    format!("{}.{:06}", time.as_secs(), time.subsec_micros())
}

fn describe_processor() -> Option<String> {
    let mut usage = unsafe { mem::zeroed() };
    unsafe { getrusage(RUSAGE_SELF, &mut usage) };
    let fields = [
        ("used_cpu_sys", show_time(usage.ru_stime)),
        ("used_cpu_user", show_time(usage.ru_utime)),
        ("used_cpu_sys_children", NO_TIME.into()),
        ("used_cpu_user_children", NO_TIME.into()),
        ("used_active_time_main_thread", show_active_time()),
    ];
    write_section("CPU", &fields)
}

fn describe_cluster() -> Option<String> {
    let is_on = i32::from(cluster::is_on()).to_string();
    write_section("Cluster", &[("cluster_enabled", is_on)])
}

fn describe_details() -> Option<String> {
    let details = if cluster::is_on() {
        cluster::describe()?
    } else {
        String::new()
    };
    Some(format!("# Cluster Info\r\n{details}"))
}

fn describe_keyspace(is_free: bool) -> Option<String> {
    let opened = (0..database_count()).filter(|database| DATA[*database].get().is_some());
    let databases = opened.filter_map(|database| counts::describe_database(database, is_free));
    Some(format!("# Keyspace\r\n{}", databases.collect::<String>()))
}

pub fn show(sections: &[Key], is_free: bool, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let is_wanted = |name: &[u8]| {
        let is_default = !NOT_IN_DEFAULT.contains(&name);
        let groups = &GROUPS[..2 + usize::from(is_default)];
        let is_one = |section: &Key| {
            let mut names = groups.iter().chain([&name]);
            names.any(|name| section.eq_ignore_ascii_case(name))
        };
        sections.is_empty() && is_default || sections.iter().any(is_one)
    };
    let wanted = SECTIONS.iter().filter(|(name, _)| is_wanted(name));
    let shown = wanted.map(|(_, describe)| describe(is_free));
    let shown = shown.collect::<Option<Vec<_>>>()?;
    show_text(&shown.join("\r\n"), protocol, replies)
}
