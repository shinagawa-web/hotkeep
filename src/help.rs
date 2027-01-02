use std::io::Write;

const TEXTS: [(&str, &str); 14] = [
    (
        "ACL",
        "\
CAT [<category>]
    List the categories of commands, or the commands of one.
DELROLE <rolename> [<rolename> ...]
    Remove these roles, which no user may have.
DELUSER <username> [<username> ...]
    Remove these users and close their connections.
DIGEST
    Show a text that is the same as long as all rules are the same.
DRYRUN <username> <command> [<arg> ...]
    Show if the user may run the command, which is not run.
GENPASS [<bits>]
    Make a password of random digits, with 256 bits if no number is given.
GETROLE <rolename>
    Describe one role and name its users.
GETUSER <username>
    Describe one user.
LIST
    Show all roles and users with their rules.
LOAD
    Take the users of the file that the setting aclfile names.
LOG [<count>|RESET]
    Show the newest refused commands and logins, or forget them.
ROLES
    List the names of all roles.
SAVE
    Write all users to the file that the setting aclfile names.
SETROLE <rolename> [<rule> ...]
    Change the rules of a role, which is made if missing.
SETUSER <username> [<rule> ...]
    Change the rules of a user, who is made if missing.
USERS
    List the names of all users.
WHOAMI
    Show the name of the user of this connection.",
    ),
    (
        "CLIENT",
        "\
CACHING (YES|NO)
    Track the keys of the next command with OPTIN, or leave them out with OPTOUT.
CAPA <option> [<option> ...]
    Note what this client can do. The option REDIRECT shows r in the field capa.
GETNAME
    Show the name of this connection.
GETREDIR
    Show the number of the client that is told of changed keys for this one.
ID
    Show the number of this connection.
IMPORT-SOURCE (ON|OFF)
    Show this connection keys that are over, while the setting import-mode is on.
INFO
    Describe this connection.
KILL <ip:port>
    Close the connection that comes from this address.
KILL <option> <value> [<option> <value> [...]]
    Close the connections that fit all options, which are those of LIST.
LIST [options ...]
    Describe the connections that fit all options. Options are:
    ADDR, CAPA, DB, FLAGS, ID, IDLE, IP, LADDR, LIB-NAME, LIB-VER, MAXAGE, NAME,
    SKIPME, TYPE and USER, each with a value.
NO-EVICT (ON|OFF)
    Accept the setting, which changes nothing here.
NO-TOUCH (ON|OFF)
    Choose if reads of this connection leave the idle time of keys as it is.
REPLY (ON|OFF|SKIP)
    Send replies to this connection, send none or leave out the next one.
SETINFO <option> <value>
    Note the library of this client. Options are LIB-NAME and LIB-VER.
SETNAME <name>
    Name this connection.
PAUSE <timeout> [WRITE|ALL]
    Hold the commands of all clients, or only writes, for these milliseconds.
TRACKING (ON|OFF) [REDIRECT <id>] [BCAST] [PREFIX <prefix> [...]] [OPTIN] [OPTOUT] [NOLOOP]
    Tell this connection when keys change that it has read, or all keys with a prefix.
TRACKINGINFO
    Show how this connection tracks keys.
UNBLOCK <clientid> [TIMEOUT|ERROR]
    End the waiting command of this client, as if its time was over or with an error.
UNPAUSE
    Let the clients go on that PAUSE holds.",
    ),
    (
        "CLUSTER",
        "\
ADDSLOTS <slot> [<slot> ...]
    Give slots without an owner to this node.
ADDSLOTSRANGE <start slot> <end slot> [<start slot> <end slot> ...]
    Give ranges of slots without an owner to this node.
BUMPEPOCH
    Raise the config epoch of this node, if it is not the highest one.
CANCELSLOTMIGRATIONS
    End the moves of slots that run.
COUNT-FAILURE-REPORTS <node-id>
    Count the nodes that report this node as failing.
COUNTKEYSINSLOT <slot>
    Count the keys of a slot on this node.
DELSLOTS <slot> [<slot> ...]
    Leave slots without an owner.
DELSLOTSRANGE <start slot> <end slot> [<start slot> <end slot> ...]
    Leave ranges of slots without an owner.
FAILOVER [FORCE|TAKEOVER]
    Make this replica a primary.
FLUSHSLOT <slot> [ASYNC|SYNC]
    Remove all keys of a slot on this node.
FLUSHSLOTS
    Leave all slots of this node without an owner.
FORGET <node-id>
    Remove a node from those that this node knows.
GETKEYSINSLOT <slot> <count>
    List up to this number of keys of a slot on this node.
GETSLOTMIGRATIONS
    Describe the moves of slots that run or are over, the newest first.
INFO
    Describe the state of the cluster.
KEYSLOT <key>
    Show the slot of a key.
LINKS
    List the links between this node and the others.
MEET <ip> <port> [<bus-port>]
    Connect this node with another one.
MIGRATESLOTS SLOTSRANGE <start slot> <end slot> [<start slot> <end slot> ...] NODE <node-id> [...]
    Move ranges of slots with their keys to another node.
MYID
    Show the id of this node.
MYSHARDID
    Show the id of the shard of this node.
NODES
    Describe the nodes that this node knows, one in each line.
REPLICAS <node-id>
    Describe the replicas of a primary.
REPLICATE <node-id>
    Make this node a replica of a primary.
RESET [HARD|SOFT]
    Forget the other nodes and all slots, with HARD also the id of this node.
SAVECONFIG
    Write the file of the cluster at once.
SET-CONFIG-EPOCH <epoch>
    Set the config epoch of a new node.
SETSLOT <slot> (IMPORTING <node-id>|MIGRATING <node-id>|STABLE|NODE <node-id>)
    Change the state or the owner of a slot.
SHARDS
    Describe the shards with their slots and nodes.
SLOT-STATS (SLOTSRANGE <start slot> <end slot>|ORDERBY key-count [LIMIT <count>] [ASC|DESC])
    Count the keys of slots of this node, in a range or in the order of these counts.
SLOTS
    List the ranges of slots with their nodes.",
    ),
    (
        "COMMAND",
        "\
(no subcommand)
    Describe all commands.
COUNT
    Count the commands.
DOCS [<command-name> ...]
    Show the group, arguments and subcommands of the named commands, or of all.
GETKEYS <full-command>
    Find the keys in a command with its arguments.
GETKEYSANDFLAGS <full-command>
    Find the keys in a command, each with flags that tell how it is used.
INFO [<command-name> ...]
    Describe the named commands, or all without a name.
LIST [FILTERBY (ACLCAT <category>|PATTERN <pattern>|MODULE <module-name>)]
    List the names of all commands, or of those that a filter finds.",
    ),
    (
        "COMMANDLOG",
        "\
GET <count> <type>
    Show the newest entries of a log, or all with a count of -1.
    Types are slow, large-request and large-reply.
LEN <type>
    Count the entries of a log.
RESET <type>
    Empty a log.",
    ),
    (
        "CONFIG",
        "\
GET <pattern>
    Show the settings with names that fit the pattern.
INFO <pattern>
    Describe the settings with names that fit the pattern: type, flags and limits.
RESETSTAT
    Start the counts of INFO again.
REWRITE
    Write the settings to the file that the server was started with.
SET <directive> <value>
    Change a setting.",
    ),
    (
        "FUNCTION",
        "\
DELETE <LIBRARY NAME>
    Remove a library with its functions.
DUMP
    Show all libraries as bytes for RESTORE.
FLUSH [ASYNC|SYNC]
    Remove all libraries.
KILL
    Stop the function that runs, if it has not written yet.
LIST [LIBRARYNAME PATTERN] [WITHCODE]
    Describe the libraries, all or those with names that fit the pattern.
LOAD [REPLACE] <FUNCTION CODE>
    Add a library, with REPLACE also in place of one with the same name.
RESTORE <PAYLOAD> [FLUSH|APPEND|REPLACE]
    Add the libraries of a DUMP. FLUSH removes all others first, APPEND
    refuses names that are in use, and REPLACE takes the new libraries.
STATS
    Describe the function that runs, and count libraries and functions.",
    ),
    (
        "HOTKEYS",
        "\
GET
    List the keys used most in the last second.
RESET
    Forget the counted keys.",
    ),
    (
        "LATENCY",
        "\
DOCTOR
    Describe the slow moments in words.
GRAPH <event>
    Draw the slow moments of an event.
HISTOGRAM [COMMAND ...]
    Show how long calls took, of all commands or of the named ones.
HISTORY <event>
    List the slow moments of an event.
LATEST
    Show the last slow moment of each event.
RESET [<event> ...]
    Forget the slow moments, of all events or of the named ones.",
    ),
    (
        "MEMORY",
        "\
DOCTOR
    Look for problems with the memory and tell what to do.
MALLOC-STATS
    Show the figures of the allocator.
PURGE
    Give unused memory back to the system.
STATS
    Show where the memory goes.
USAGE <key> [SAMPLES <count>]
    Show the bytes that a key and its value take.",
    ),
    (
        "MODULE",
        "\
LIST
    List the loaded modules, which are none here.",
    ),
    (
        "PUBSUB",
        "\
CHANNELS [<pattern>]
    List the channels with subscribers, all or those that fit the pattern.
NUMPAT
    Count the patterns with subscribers.
NUMSUB [<channel> ...]
    Count the subscribers of each channel, without those of patterns.
SHARDCHANNELS [<pattern>]
    List the sharded channels with subscribers, as CHANNELS does.
SHARDNUMSUB [<shardchannel> ...]
    Count the subscribers of each sharded channel.",
    ),
    (
        "SCRIPT",
        "\
EXISTS <sha1> [<sha1> ...]
    Show for each hash if its script is kept.
FLUSH [ASYNC|SYNC]
    Forget all scripts.
KILL
    Stop the script that runs, if it has not written yet.
LOAD <script>
    Keep a script without running it, and show its hash.
SHOW <sha1>
    Show the text of a script.",
    ),
    (
        "SLOWLOG",
        "\
GET [<count>]
    Show the newest slow commands, 10 without a count and all with -1.
LEN
    Count the entries of the log.
RESET
    Empty the log.",
    ),
];
const END: [&str; 2] = ["HELP", "    Print this help."];

pub fn write(name: &[u8], replies: &mut Vec<u8>) -> Option<()> {
    let mut texts = TEXTS.iter();
    let (name, text) = texts.find(|(known, _)| known.as_bytes() == name)?;
    let count = 1 + text.lines().count() + END.len();
    let start = "<subcommand> [<arg> [value] [opt] ...]. Subcommands are:";
    write!(replies, "*{count}\r\n+{name} {start}\r\n").ok()?;
    for line in text.lines().chain(END) {
        write!(replies, "+{line}\r\n").ok()?;
    }
    Some(())
}
