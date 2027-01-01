use std::io::Write;

const TEXTS: [(&str, &str); 4] = [
    (
        "CLIENT",
        "\
GETNAME
    Show the name of this connection.
ID
    Show the number of this connection.
INFO
    Describe this connection.
KILL <ip:port>
    Close the connection that comes from this address.
KILL <option> <value> [<option> <value> [...]]
    Close the connections that fit all options, which are those of LIST.
LIST [options ...]
    Describe the connections that fit all options. Options are:
    ADDR, DB, FLAGS, ID, IDLE, IP, LADDR, LIB-NAME, LIB-VER, MAXAGE, NAME,
    SKIPME, TYPE and USER, each with a value.
NO-EVICT (ON|OFF)
    Accept the setting, which changes nothing here.
NO-TOUCH (ON|OFF)
    Choose if reads of this connection leave the idle time of keys as it is.
SETINFO <option> <value>
    Note the library of this client. Options are LIB-NAME and LIB-VER.
SETNAME <name>
    Name this connection.
PAUSE <timeout> [WRITE|ALL]
    Hold the commands of all clients, or only writes, for these milliseconds.
TRACKING OFF
    Accept that keys are not tracked, which is always so.
UNPAUSE
    Let the clients go on that PAUSE holds.",
    ),
    (
        "COMMAND",
        "\
(no subcommand)
    Describe all commands.
COUNT
    Count the commands.
GETKEYS <full-command>
    Find the keys in a command with its arguments.
INFO [<command-name> ...]
    Describe the named commands, or all without a name.",
    ),
    (
        "CONFIG",
        "\
GET <pattern>
    Show the settings with names that fit the pattern.
RESETSTAT
    Start the counts of INFO again.
SET <directive> <value>
    Change a setting.",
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
