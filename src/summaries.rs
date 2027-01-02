pub const SUMMARIES: &str = "\
    acl 6.0.0 Groups the commands for users and their rights.\n\
    acl|cat 6.0.0 Lists the categories of commands, or the commands of one category.\n\
    acl|delrole 9.2.0 Deletes roles.\n\
    acl|deluser 6.0.0 Deletes users and closes their connections.\n\
    acl|digest 9.2.0 Gives a digest of the users and roles.\n\
    acl|dryrun 7.0.0 Tells whether a user may run a command, without running it.\n\
    acl|genpass 6.0.0 Makes a random password that is hard to guess.\n\
    acl|getrole 9.2.0 Shows the rules of a role.\n\
    acl|getuser 6.0.0 Shows the rules of a user.\n\
    acl|help 6.0.0 Lists the subcommands of ACL.\n\
    acl|list 6.0.0 Lists all users with their rules.\n\
    acl|load 6.0.0 Reads the users again from the ACL file.\n\
    acl|log 6.0.0 Lists the requests that were refused lately, or clears that list.\n\
    acl|roles 9.2.0 Lists the names of all roles.\n\
    acl|save 6.0.0 Writes the users to the ACL file.\n\
    acl|setrole 9.2.0 Creates a role or changes its rules.\n\
    acl|setuser 6.0.0 Creates a user or changes its rules.\n\
    acl|users 6.0.0 Lists the names of all users.\n\
    acl|whoami 6.0.0 Gives the name of the user of this connection.\n\
    append 2.0.0 Adds text to the end of a string, which is created if it is missing.\n\
    asking 3.0.0 Lets the next request use a slot that is being moved here.\n\
    auth 1.0.0 Logs the connection in.\n\
    bgrewriteaof 1.0.0 Writes the append only file anew in the background.\n\
    bgsave 1.0.0 Saves the data to a file in the background.\n\
    bitcount 2.6.0 Counts the bits that are set in a string.\n\
    bitfield 3.2.0 Reads and changes whole numbers inside of a string.\n\
    bitfield_ro 6.0.0 Reads whole numbers inside of a string.\n\
    bitop 2.6.0 Combines strings bit by bit and stores the result.\n\
    bitpos 2.8.7 Finds the first bit of a string that is set or not set.\n\
    blmove 6.2.0 Moves an element from one list to another, and waits if there is none.\n\
    blmpop 7.0.0 Takes elements from the first list that has some, and waits if none has.\n\
    blpop 2.0.0 Takes the first element of the first list that has one, and waits if none has.\n\
    brpop 2.0.0 Takes the last element of the first list that has one, and waits if none has.\n\
    brpoplpush 2.2.0 Moves the last element of a list to the front of another, and can wait.\n\
    bzmpop 7.0.0 Takes members from the first sorted set that has some, and waits if none has.\n\
    bzpopmax 5.0.0 Takes the member with the highest score, and waits if there is none.\n\
    bzpopmin 5.0.0 Takes the member with the lowest score, and waits if there is none.\n\
    client 2.4.0 Groups the commands for connections.\n\
    client|caching 6.0.0 Says whether the keys of the next request are tracked.\n\
    client|getname 2.6.9 Gives the name of this connection.\n\
    client|getredir 6.0.0 Gives the client that gets the tracking messages of this one.\n\
    client|help 5.0.0 Lists the subcommands of CLIENT.\n\
    client|id 5.0.0 Gives the number of this connection.\n\
    client|import-source 8.1.0 Marks this connection as one that imports data.\n\
    client|info 6.2.0 Describes this connection.\n\
    client|kill 2.4.0 Closes the connections that match.\n\
    client|list 2.4.0 Describes the open connections.\n\
    client|no-evict 7.0.0 Protects this connection from being closed to save memory.\n\
    client|no-touch 7.2.0 Says whether requests of this connection count as uses of a key.\n\
    client|pause 3.0.0 Makes the requests of all clients wait for some time.\n\
    client|setinfo 7.2.0 Notes the name or the version of the library of the client.\n\
    client|setname 2.6.9 Names this connection.\n\
    client|tracking 6.0.0 Turns messages about changed keys on or off for this connection.\n\
    client|trackinginfo 6.2.0 Shows how keys are tracked for this connection.\n\
    client|unblock 5.0.0 Ends the wait of another client.\n\
    client|unpause 6.2.0 Ends the pause of all clients.\n\
    cluster 3.0.0 Groups the commands for clusters.\n\
    clusterscan 9.1.0 Goes through the keys of all servers of a cluster, step by step.\n\
    cluster|addslots 3.0.0 Gives slots to this server.\n\
    cluster|addslotsrange 7.0.0 Gives ranges of slots to this server.\n\
    cluster|bumpepoch 3.0.0 Raises the epoch of this server.\n\
    cluster|cancelslotmigrations 9.0.0 Stops all moves of slots that go on.\n\
    cluster|count-failure-reports 3.0.0 Counts the servers that report a server as failed.\n\
    cluster|countkeysinslot 3.0.0 Counts the keys of a slot.\n\
    cluster|delslots 3.0.0 Takes slots away from their server, as this server sees it.\n\
    cluster|delslotsrange 7.0.0 Takes ranges of slots away, as this server sees it.\n\
    cluster|failover 3.0.0 Makes this replica take the place of its primary.\n\
    cluster|flushslot 9.0.0 Deletes all keys of a slot.\n\
    cluster|flushslots 3.0.0 Takes all slots away from this server.\n\
    cluster|forget 3.0.0 Removes a server from those that this server knows.\n\
    cluster|getkeysinslot 3.0.0 Lists keys of a slot.\n\
    cluster|getslotmigrations 9.0.0 Lists the moves of slots, running and ended.\n\
    cluster|help 5.0.0 Lists the subcommands of CLUSTER.\n\
    cluster|info 3.0.0 Describes the state of the cluster.\n\
    cluster|keyslot 3.0.0 Gives the slot of a key.\n\
    cluster|links 7.0.0 Lists the connections to the other servers of the cluster.\n\
    cluster|meet 3.0.0 Makes this server join another one in a cluster.\n\
    cluster|migrateslots 9.0.0 Starts to move slots to other servers.\n\
    cluster|myid 3.0.0 Gives the id of this server in the cluster.\n\
    cluster|myshardid 7.2.0 Gives the id of the shard of this server.\n\
    cluster|nodes 3.0.0 Describes all servers of the cluster as text.\n\
    cluster|replicas 5.0.0 Lists the replicas of a primary.\n\
    cluster|replicate 3.0.0 Makes this server a replica of another one in the cluster.\n\
    cluster|reset 3.0.0 Makes this server forget its cluster.\n\
    cluster|saveconfig 3.0.0 Writes the state of the cluster to its file.\n\
    cluster|set-config-epoch 3.0.0 Sets the epoch of a new server.\n\
    cluster|setslot 3.0.0 Notes the owner of a slot or that the slot is being moved.\n\
    cluster|shards 7.0.0 Lists the shards with their slots and servers.\n\
    cluster|slaves 3.0.0 Lists the replicas of a primary.\n\
    cluster|slot-stats 8.0.0 Shows the use of slots.\n\
    cluster|slots 3.0.0 Lists which servers have which slots.\n\
    cluster|syncslots 9.0.0 Lets servers talk about a move of slots.\n\
    command 2.8.13 Describes all commands.\n\
    commandlog 8.1.0 Groups the commands for the logs of slow and large requests.\n\
    commandlog|get 8.1.0 Lists entries of one of the logs.\n\
    commandlog|help 8.1.0 Lists the subcommands of COMMANDLOG.\n\
    commandlog|len 8.1.0 Counts the entries of one of the logs.\n\
    commandlog|reset 8.1.0 Clears one of the logs.\n\
    command|count 2.8.13 Counts the commands.\n\
    command|docs 7.0.0 Explains commands and their arguments.\n\
    command|getkeys 2.8.13 Finds the keys of a request.\n\
    command|getkeysandflags 7.0.0 Finds the keys of a request and how it uses them.\n\
    command|help 5.0.0 Lists the subcommands of COMMAND.\n\
    command|info 2.8.13 Describes the named commands.\n\
    command|list 7.0.0 Lists the names of commands.\n\
    config 2.0.0 Groups the commands for settings.\n\
    config|get 2.0.0 Shows the settings that match.\n\
    config|help 5.0.0 Lists the subcommands of CONFIG.\n\
    config|info 9.2.0 Describes the settings that match.\n\
    config|resetstat 2.0.0 Sets the counts of INFO back to zero.\n\
    config|rewrite 2.8.0 Writes the settings of now to the configuration file.\n\
    config|set 2.0.0 Changes settings while the server runs.\n\
    copy 6.2.0 Copies a key to another name.\n\
    dbsize 1.0.0 Counts the keys of the database.\n\
    debug 1.0.0 Groups commands for tests of the server.\n\
    decr 1.0.0 Lowers a number by one, starting from 0 if the key is missing.\n\
    decrby 1.0.0 Lowers a number by the given amount, starting from 0 if the key is missing.\n\
    del 1.0.0 Deletes keys.\n\
    delex 9.2.0 Deletes a key if a condition is met.\n\
    delifeq 9.0.0 Deletes a key if it has the given value.\n\
    discard 2.0.0 Throws away the requests of a transaction.\n\
    dump 2.6.0 Gives the value of a key as bytes that RESTORE reads.\n\
    echo 1.0.0 Gives back the text that was sent.\n\
    eval 2.6.0 Runs a Lua script.\n\
    eval_ro 7.0.0 Runs a Lua script that may only read.\n\
    evalsha 2.6.0 Runs a known Lua script by its digest.\n\
    evalsha_ro 7.0.0 Runs a known Lua script by its digest, which may only read.\n\
    exec 1.2.0 Runs the requests of a transaction.\n\
    exists 1.0.0 Counts the given keys that exist.\n\
    expire 1.0.0 Makes a key end after some seconds.\n\
    expireat 1.2.0 Makes a key end at a time in seconds.\n\
    expiretime 7.0.0 Gives the time in seconds at which a key ends.\n\
    failover 6.2.0 Makes a replica take the place of this server.\n\
    fcall 7.0.0 Runs a function of a library.\n\
    fcall_ro 7.0.0 Runs a function of a library, which may only read.\n\
    flushall 1.0.0 Deletes the keys of all databases.\n\
    flushdb 1.0.0 Deletes the keys of this database.\n\
    function 7.0.0 Groups the commands for libraries of functions.\n\
    function|delete 7.0.0 Deletes a library with its functions.\n\
    function|dump 7.0.0 Gives all libraries as bytes that FUNCTION RESTORE reads.\n\
    function|flush 7.0.0 Deletes all libraries.\n\
    function|help 7.0.0 Lists the subcommands of FUNCTION.\n\
    function|kill 7.0.0 Stops the function that runs.\n\
    function|list 7.0.0 Lists the libraries.\n\
    function|load 7.0.0 Adds a library.\n\
    function|restore 7.0.0 Adds the libraries that FUNCTION DUMP gave.\n\
    function|stats 7.0.0 Shows the function that runs and counts of the libraries.\n\
    geoadd 3.2.0 Adds places to a geo index, or moves them.\n\
    geodist 3.2.0 Gives the distance between two places.\n\
    geohash 3.2.0 Gives the geohash of places as text.\n\
    geopos 3.2.0 Gives the longitude and latitude of places.\n\
    georadius 3.2.0 Finds places near a point, and can store them.\n\
    georadius_ro 3.2.10 Finds places near a point.\n\
    georadiusbymember 3.2.0 Finds places near another place, and can store them.\n\
    georadiusbymember_ro 3.2.10 Finds places near another place.\n\
    geosearch 6.2.0 Finds places inside of a circle, a box or a polygon.\n\
    geosearchstore 6.2.0 Finds places inside of an area and stores them.\n\
    get 1.0.0 Gives the value of a string.\n\
    getbit 2.2.0 Gives one bit of a string.\n\
    getdel 6.2.0 Gives the value of a string and deletes the key.\n\
    getex 6.2.0 Gives the value of a string and sets when it ends.\n\
    getrange 2.4.0 Gives a part of a string.\n\
    getset 1.0.0 Sets a string and gives the value from before.\n\
    hdel 2.0.0 Deletes fields of a hash.\n\
    hello 6.0.0 Chooses the protocol of this connection and describes the server.\n\
    hexists 2.0.0 Tells whether a hash has a field.\n\
    hexpire 9.0.0 Makes fields of a hash end after some seconds.\n\
    hexpireat 9.0.0 Makes fields of a hash end at a time in seconds.\n\
    hexpiretime 9.0.0 Gives the times in seconds at which fields of a hash end.\n\
    hget 2.0.0 Gives the value of a field of a hash.\n\
    hgetall 2.0.0 Gives all fields and values of a hash.\n\
    hgetdel 9.1.0 Gives the values of fields of a hash and deletes the fields.\n\
    hgetex 9.0.0 Gives the values of fields of a hash and sets when they end.\n\
    hincrby 2.0.0 Adds a whole number to a field of a hash.\n\
    hincrbyfloat 2.6.0 Adds a number to a field of a hash.\n\
    hkeys 2.0.0 Lists the fields of a hash.\n\
    hlen 2.0.0 Counts the fields of a hash.\n\
    hmget 2.0.0 Gives the values of several fields of a hash.\n\
    hmset 2.0.0 Sets several fields of a hash.\n\
    hotkeys 9.2.0 Groups the commands for the keys that are used most.\n\
    hotkeys|get 9.2.0 Lists the keys that are used most.\n\
    hotkeys|help 9.2.0 Lists the subcommands of HOTKEYS.\n\
    hotkeys|reset 9.2.0 Forgets how often keys were used.\n\
    hpersist 9.0.0 Makes fields of a hash stay for good.\n\
    hpexpire 9.0.0 Makes fields of a hash end after some milliseconds.\n\
    hpexpireat 9.0.0 Makes fields of a hash end at a time in milliseconds.\n\
    hpexpiretime 9.0.0 Gives the times in milliseconds at which fields of a hash end.\n\
    hpttl 9.0.0 Gives the milliseconds that fields of a hash have left.\n\
    hrandfield 6.2.0 Gives random fields of a hash.\n\
    hscan 2.8.0 Goes through the fields of a hash, step by step.\n\
    hset 2.0.0 Sets fields of a hash.\n\
    hsetex 9.0.0 Sets fields of a hash and when they end.\n\
    hsetnx 2.0.0 Sets a field of a hash if it is missing.\n\
    hstrlen 3.2.0 Gives the length of the value of a field of a hash.\n\
    httl 9.0.0 Gives the seconds that fields of a hash have left.\n\
    hvals 2.0.0 Lists the values of a hash.\n\
    incr 1.0.0 Raises a number by one, starting from 0 if the key is missing.\n\
    incrby 1.0.0 Raises a number by a whole amount, starting from 0 if the key is missing.\n\
    incrbyfloat 2.6.0 Raises a number by any amount, starting from 0 if the key is missing.\n\
    increx 9.2.0 Raises a number within limits and sets when it ends.\n\
    info 1.0.0 Describes the server and its use.\n\
    keys 1.0.0 Lists all keys that match a pattern.\n\
    lastsave 1.0.0 Gives the time of the last save that worked.\n\
    latency 2.8.13 Groups the commands for delays of the server.\n\
    latency|doctor 2.8.13 Explains the delays in words.\n\
    latency|graph 2.8.13 Draws the delays of an event.\n\
    latency|help 2.8.13 Lists the subcommands of LATENCY.\n\
    latency|histogram 7.0.0 Shows how long commands take.\n\
    latency|history 2.8.13 Lists the delays of an event.\n\
    latency|latest 2.8.13 Lists the last delay of each event.\n\
    latency|reset 2.8.13 Forgets the delays of events.\n\
    lcs 7.0.0 Finds the longest text that two strings have in common, with gaps.\n\
    lindex 1.0.0 Gives the element at a place of a list.\n\
    linsert 2.2.0 Puts an element before or after another one of a list.\n\
    llen 1.0.0 Counts the elements of a list.\n\
    lmove 6.2.0 Moves an element from one list to another.\n\
    lmpop 7.0.0 Takes elements from the first list that has some.\n\
    lolwut 5.0.0 Shows a piece of computer art and the version.\n\
    lpop 1.0.0 Takes elements from the front of a list.\n\
    lpos 6.0.6 Finds the places of an element in a list.\n\
    lpush 1.0.0 Puts elements at the front of a list, which is created if it is missing.\n\
    lpushx 2.2.0 Puts elements at the front of a list that exists.\n\
    lrange 1.0.0 Gives a part of a list.\n\
    lrem 1.0.0 Removes elements that are equal to a value from a list.\n\
    lset 1.0.0 Replaces the element at a place of a list.\n\
    ltrim 1.0.0 Keeps only a part of a list.\n\
    memory 4.0.0 Groups the commands for the use of memory.\n\
    memory|doctor 4.0.0 Explains problems with memory in words.\n\
    memory|help 4.0.0 Lists the subcommands of MEMORY.\n\
    memory|malloc-stats 4.0.0 Shows what the allocator counts.\n\
    memory|purge 4.0.0 Asks the allocator to give free memory back.\n\
    memory|stats 4.0.0 Shows what the memory is used for.\n\
    memory|usage 4.0.0 Estimates the memory of a key.\n\
    mget 1.0.0 Gives the values of several strings.\n\
    migrate 2.6.0 Moves keys to another server.\n\
    module 4.0.0 Groups the commands for modules.\n\
    module|help 5.0.0 Lists the subcommands of MODULE.\n\
    module|list 4.0.0 Lists the modules.\n\
    monitor 1.0.0 Shows all requests as they come.\n\
    move 1.0.0 Moves a key to another database.\n\
    mset 1.0.1 Sets several strings.\n\
    msetex 9.1.0 Sets several strings and when they end, if a condition is met.\n\
    msetnx 1.0.1 Sets several strings if none of the keys exists.\n\
    multi 1.2.0 Starts a transaction.\n\
    object 2.2.3 Groups the commands for how a value is kept.\n\
    object|encoding 2.2.3 Gives the encoding of a value.\n\
    object|freq 4.0.0 Tells how often a key is used.\n\
    object|help 6.2.0 Lists the subcommands of OBJECT.\n\
    object|idletime 2.2.3 Gives the seconds since a key was last used.\n\
    object|refcount 2.2.3 Gives the number of uses of a value in memory.\n\
    persist 2.2.0 Makes a key stay for good.\n\
    pexpire 2.6.0 Makes a key end after some milliseconds.\n\
    pexpireat 2.6.0 Makes a key end at a time in milliseconds.\n\
    pexpiretime 7.0.0 Gives the time in milliseconds at which a key ends.\n\
    pfadd 2.8.9 Adds elements to a HyperLogLog, which is created if it is missing.\n\
    pfcount 2.8.9 Estimates how many different elements HyperLogLogs have seen.\n\
    pfdebug 2.8.9 Shows and changes how a HyperLogLog is kept, for tests of the server.\n\
    pfmerge 2.8.9 Joins HyperLogLogs into one.\n\
    pfselftest 2.8.9 Tests how HyperLogLogs are kept and counted.\n\
    phdel 9.2.0 Deletes fields of a path hash at one path.\n\
    phget 9.2.0 Gives the values of fields of a path hash at one path.\n\
    phgetall 9.2.0 Gives all fields and values of a path hash at one path.\n\
    phmget 9.2.0 Gives the values of fields of a path hash at several paths.\n\
    phmset 9.2.0 Sets fields of a path hash at several paths.\n\
    phpathcount 9.2.0 Counts the paths of a path hash.\n\
    phpathdel 9.2.0 Deletes a path of a path hash, or all paths with a prefix.\n\
    phpathexists 9.2.0 Tells whether a path hash has a path.\n\
    phpathscan 9.2.0 Goes through the paths of a path hash, step by step.\n\
    phprefixes 9.2.0 Lists the paths of a path hash that a longer path starts with.\n\
    phscan 9.2.0 Goes through the fields of a path hash at one path, step by step.\n\
    phset 9.2.0 Sets fields of a path hash at one path.\n\
    ping 1.0.0 Tells that the server is there.\n\
    psetex 2.6.0 Sets a string that ends after some milliseconds.\n\
    psubscribe 2.0.0 Listens to the channels that match patterns.\n\
    pttl 2.6.0 Gives the milliseconds that a key has left.\n\
    publish 2.0.0 Sends a message to a channel.\n\
    pubsub 2.8.0 Groups the commands for channels.\n\
    pubsub|channels 2.8.0 Lists the channels that have listeners.\n\
    pubsub|help 6.2.0 Lists the subcommands of PUBSUB.\n\
    pubsub|numpat 2.8.0 Counts the patterns that clients listen to.\n\
    pubsub|numsub 2.8.0 Counts the listeners of channels.\n\
    pubsub|shardchannels 7.0.0 Lists the shard channels that have listeners.\n\
    pubsub|shardnumsub 7.0.0 Counts the listeners of shard channels.\n\
    punsubscribe 2.0.0 Stops listening to the channels that match patterns.\n\
    quit 1.0.0 Closes the connection.\n\
    randomkey 1.0.0 Gives a random key.\n\
    readonly 3.0.0 Lets this connection read from a replica of a cluster.\n\
    readwrite 3.0.0 Ends what READONLY allowed.\n\
    rename 1.0.0 Gives a key another name, also when that name is taken.\n\
    renamenx 1.0.0 Gives a key another name if that name is free.\n\
    replicaof 5.0.0 Makes this server a replica of another one, or a primary.\n\
    reset 6.2.0 Sets the connection back to how it was when it was opened.\n\
    restore 2.6.0 Creates a key from the bytes of DUMP.\n\
    restore-asking 3.0.0 Creates a key of a slot that is being moved here.\n\
    role 2.8.12 Tells whether this server is a primary or a replica, and of whom.\n\
    rpop 1.0.0 Takes elements from the end of a list.\n\
    rpoplpush 1.2.0 Moves the last element of a list to the front of another.\n\
    rpush 1.0.0 Puts elements at the end of a list, which is created if it is missing.\n\
    rpushx 2.2.0 Puts elements at the end of a list that exists.\n\
    sadd 1.0.0 Adds members to a set, which is created if it is missing.\n\
    save 1.0.0 Saves the data to a file and waits for the end.\n\
    scan 2.8.0 Goes through the keys of the database, step by step.\n\
    scard 1.0.0 Counts the members of a set.\n\
    script 2.6.0 Groups the commands for Lua scripts.\n\
    script|exists 2.6.0 Tells which scripts are known, by their digests.\n\
    script|flush 2.6.0 Forgets all scripts.\n\
    script|help 5.0.0 Lists the subcommands of SCRIPT.\n\
    script|kill 2.6.0 Stops the script that runs.\n\
    script|load 2.6.0 Keeps a script, to be run by its digest.\n\
    script|show 8.0.0 Gives the text of a known script.\n\
    sdiff 1.0.0 Lists the members of a set that other sets do not have.\n\
    sdiffstore 1.0.0 Stores the members of a set that other sets do not have.\n\
    select 1.0.0 Chooses the database of this connection.\n\
    set 1.0.0 Sets a string, in place of any value of the key.\n\
    setbit 2.2.0 Sets one bit of a string.\n\
    setex 2.0.0 Sets a string that ends after some seconds.\n\
    setnx 1.0.0 Sets a string if the key is missing.\n\
    setrange 2.2.0 Writes over a part of a string.\n\
    shutdown 1.0.0 Ends the server, and can save the data first.\n\
    sinter 1.0.0 Lists the members that all sets have.\n\
    sintercard 7.0.0 Counts the members that all sets have.\n\
    sinterstore 1.0.0 Stores the members that all sets have.\n\
    sismember 1.0.0 Tells whether a set has a member.\n\
    slaveof 1.0.0 Makes this server a replica of another one, or a primary.\n\
    slowlog 2.2.12 Groups the commands for the log of slow requests.\n\
    slowlog|get 2.2.12 Lists entries of the log of slow requests.\n\
    slowlog|help 6.2.0 Lists the subcommands of SLOWLOG.\n\
    slowlog|len 2.2.12 Counts the entries of the log of slow requests.\n\
    slowlog|reset 2.2.12 Clears the log of slow requests.\n\
    smembers 1.0.0 Lists the members of a set.\n\
    smismember 6.2.0 Tells which of several members a set has.\n\
    smove 1.0.0 Moves a member from one set to another.\n\
    sort 1.0.0 Sorts a list, a set or a sorted set, and can store the result.\n\
    sort_ro 7.0.0 Sorts a list, a set or a sorted set.\n\
    spop 1.0.0 Takes random members out of a set.\n\
    spublish 7.0.0 Sends a message to a shard channel.\n\
    srandmember 1.0.0 Gives random members of a set.\n\
    srem 1.0.0 Removes members from a set.\n\
    sscan 2.8.0 Goes through the members of a set, step by step.\n\
    ssubscribe 7.0.0 Listens to shard channels.\n\
    strlen 2.2.0 Gives the length of a string.\n\
    subscribe 2.0.0 Listens to channels.\n\
    substr 1.0.0 Gives a part of a string.\n\
    sunion 1.0.0 Lists the members that any of the sets has.\n\
    sunionstore 1.0.0 Stores the members that any of the sets has.\n\
    sunsubscribe 7.0.0 Stops listening to shard channels.\n\
    swapdb 4.0.0 Swaps two databases.\n\
    time 2.6.0 Gives the time of the server.\n\
    touch 3.2.1 Counts the given keys that exist and notes that they were used.\n\
    ttl 1.0.0 Gives the seconds that a key has left.\n\
    type 1.0.0 Gives the type of a key.\n\
    unlink 4.0.0 Deletes keys and frees their memory in the background.\n\
    unsubscribe 2.0.0 Stops listening to channels.\n\
    unwatch 2.2.0 Forgets the watched keys.\n\
    wait 3.0.0 Waits until replicas have the writes of this connection.\n\
    waitaof 7.2.0 Waits until the writes of this connection are in append only files.\n\
    watch 2.2.0 Makes the next transaction depend on keys that stay as they are.\n\
    xack 5.0.0 Notes that a group is done with entries of a stream.\n\
    xackdel 9.2.0 Notes that a group is done with entries and deletes them.\n\
    xadd 5.0.0 Adds an entry to a stream, which is created if it is missing.\n\
    xautoclaim 6.2.0 Gives a consumer the entries that others left for long.\n\
    xclaim 5.0.0 Gives a consumer entries that others got.\n\
    xdel 5.0.0 Deletes entries of a stream.\n\
    xdelex 9.2.0 Deletes entries of a stream and chooses what groups keep of them.\n\
    xgroup 5.0.0 Groups the commands that change consumer groups.\n\
    xgroup|create 5.0.0 Creates a consumer group.\n\
    xgroup|createconsumer 6.2.0 Creates a consumer of a group.\n\
    xgroup|delconsumer 5.0.0 Deletes a consumer of a group.\n\
    xgroup|destroy 5.0.0 Deletes a consumer group.\n\
    xgroup|help 5.0.0 Lists the subcommands of XGROUP.\n\
    xgroup|setid 5.0.0 Sets the last entry that a group got.\n\
    xinfo 5.0.0 Groups the commands that describe streams.\n\
    xinfo|consumers 5.0.0 Lists the consumers of a group.\n\
    xinfo|groups 5.0.0 Lists the groups of a stream.\n\
    xinfo|help 5.0.0 Lists the subcommands of XINFO.\n\
    xinfo|stream 5.0.0 Describes a stream.\n\
    xlen 5.0.0 Counts the entries of a stream.\n\
    xpending 5.0.0 Lists the entries that a group got and is not done with.\n\
    xrange 5.0.0 Gives the entries of a stream between two ids.\n\
    xread 5.0.0 Gives the entries of streams after an id, and can wait for new ones.\n\
    xreadgroup 5.0.0 Gives entries of streams to a consumer of a group, and can wait.\n\
    xrevrange 5.0.0 Gives the entries of a stream between two ids, the newest first.\n\
    xsetid 5.0.0 Sets the last id of a stream.\n\
    xtrim 5.0.0 Deletes the oldest entries of a stream.\n\
    zadd 1.2.0 Adds members to a sorted set, or changes their scores.\n\
    zcard 1.2.0 Counts the members of a sorted set.\n\
    zcount 2.0.0 Counts the members with scores in a range.\n\
    zdiff 6.2.0 Lists the members of a sorted set that others do not have.\n\
    zdiffstore 6.2.0 Stores the members of a sorted set that others do not have.\n\
    zincrby 1.2.0 Adds to the score of a member.\n\
    zinter 6.2.0 Lists the members that all sorted sets have.\n\
    zintercard 7.0.0 Counts the members that all sorted sets have.\n\
    zinterstore 2.0.0 Stores the members that all sorted sets have.\n\
    zlexcount 2.8.9 Counts the members between two texts.\n\
    zmpop 7.0.0 Takes members from the first sorted set that has some.\n\
    zmscore 6.2.0 Gives the scores of several members.\n\
    zpopmax 5.0.0 Takes the members with the highest scores.\n\
    zpopmin 5.0.0 Takes the members with the lowest scores.\n\
    zrandmember 6.2.0 Gives random members of a sorted set.\n\
    zrange 1.2.0 Gives the members in a range of places, scores or texts.\n\
    zrangebylex 2.8.9 Gives the members between two texts.\n\
    zrangebyscore 1.0.5 Gives the members with scores in a range.\n\
    zrangestore 6.2.0 Stores the members in a range of places, scores or texts.\n\
    zrank 2.0.0 Gives the place of a member, counted from the lowest score.\n\
    zrem 1.2.0 Removes members from a sorted set.\n\
    zremrangebylex 2.8.9 Removes the members between two texts.\n\
    zremrangebyrank 2.0.0 Removes the members in a range of places.\n\
    zremrangebyscore 1.2.0 Removes the members with scores in a range.\n\
    zrevrange 1.2.0 Gives the members in a range of places, the highest score first.\n\
    zrevrangebylex 2.8.9 Gives the members between two texts, the last first.\n\
    zrevrangebyscore 2.2.0 Gives the members with scores in a range, the highest first.\n\
    zrevrank 2.0.0 Gives the place of a member, counted from the highest score.\n\
    zscan 2.8.0 Goes through the members of a sorted set, step by step.\n\
    zscore 1.2.0 Gives the score of a member.\n\
    zunion 6.2.0 Lists the members that any of the sorted sets has.\n\
    zunionstore 2.0.0 Stores the members that any of the sorted sets has.";
