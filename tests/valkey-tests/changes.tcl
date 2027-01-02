# Loaded by the test suite of Valkey. Changes only what the suite needs to run on hotkeep.

# How Valkey encodes values and copies replies means nothing to hotkeep, the tests that set it also
# check other things.
set ::ignored_settings {
    min-string-size-avoid-copy-reply min-string-size-avoid-copy-reply-threaded
    min-io-threads-avoid-copy-reply
    hash-max-listpack-entries hash-max-listpack-value hash-max-ziplist-entries hash-max-ziplist-value
    zset-max-listpack-entries zset-max-ziplist-entries zset-max-ziplist-value
    list-max-listpack-size list-max-ziplist-size list-compress-depth
    set-max-intset-entries set-max-listpack-entries
    stream-node-max-entries stream-node-max-bytes hll-sparse-max-bytes
}

# hotkeep knows these two settings only by the older names, which Valkey takes too.
set ::older_names {
    commandlog-execution-slower-than slowlog-log-slower-than
    commandlog-slow-execution-max-len slowlog-max-len
}

# A CONFIG SET or DEBUG outside of a test that the server refuses would stop the rest of the file.
# Inside of a test it still fails the test.
rename r original_r
proc r {args} {
    set args [lmap word $args {without_debug_in_scripts $word}]
    if {[string match "*eviction is skipped during client pause*" $::cur_test]} {
        # hotkeep does not have allkeys-random. Without a policy the tests after this one cannot write.
        set args [string map {allkeys-random allkeys-lru} $args]
    }
    if {[string equal -nocase $args "debug set-disable-deny-scripts 1"]} {
        # A test before leaves 10 ms, after which Valkey lets the time in a script go on.
        set args {config set lua-time-limit 5000}
    }
    # Above this size Valkey keeps an element of a list on its own.
    if {[string match -nocase "debug quicklist-packed-threshold *" $args]} {return OK}
    if {[llength $args] == 4 && [regexp -nocase {^config set } $args]} {
        if {[lindex $args 2] in $::ignored_settings} {return OK}
        lset args 2 [string map $::older_names [lindex $args 2]]
    }
    if {$::cur_test eq "" && [regexp -nocase {^(config set|debug) } $args]} {
        catch {uplevel 1 [list original_r {*}$args]} reply
        return $reply
    }
    if {$::cur_test eq "" && [string match -nocase "hello *" $args]} {
        set ::suite_hello $args
    }
    uplevel 1 [list original_r {*}$args]
}

# Scripts may not call DEBUG. Here they wait with a loop instead of DEBUG SLEEP, and get a reply of
# the same kind as that of DEBUG PROTOCOL from other commands. No command replies with the other kinds.
# The tests expect one line for each element of a set or map, so these become numbers.
set ::other_calls {
    null {local reply = \1.call('get', 'kind')}
    double {\1.call('zadd', 'kind', 3.141, 'a') local reply = \1.call('zscore', 'kind', 'a')}
    set {\1.call('sadd', 'kind', 0, 1, 2) local reply = numbers(\1.call('smembers', 'kind'))}
    map {\1.call('hset', 'kind', 0, 0, 1, 1, 2, 0) local reply = numbers(\1.call('hgetall', 'kind'))}
}
set ::numbers {
    local function numbers(reply)
        local result = {}
        for name, value in pairs(reply) do
            value = type(value) == 'table' and numbers(value) or tonumber(value) or value
            result[tonumber(name) or name] = value
        end
        return result
    end
}
proc without_debug_in_scripts {text} {
    regsub -all {(?:redis|server)\.call\("DEBUG", "SLEEP", ([0-9.]+)\)} $text \
        {do local start = os.clock() repeat until os.clock() - start > \1 end} text
    foreach {kind calls} $::other_calls {
        append calls { \1.call('del', 'kind') return reply}
        regsub -all "(redis|server)\\.call\\('debug', 'protocol', '$kind'\\)" $text "(function() $::numbers $calls end)()" text
    }
    return $text
}

# A field of INFO that hotkeep does not have. It runs only on machines with 64 bits.
rename s original_s
proc s {args} {
    if {$args eq "arch_bits"} {return 64}
    uplevel 1 [list original_s {*}$args]
}

# The same for a server of a cluster, which R finds by its number.
rename R original_R
proc R {n args} {
    if {$::cur_test eq "" && [regexp -nocase {^(config set|debug) } $args]} {
        catch {uplevel 1 [list original_R $n {*}$args]} reply
        return $reply
    }
    uplevel 1 [list original_R $n {*}$args]
}

# The suite waits for a reply without an end. Here a reply that does not come in time is an error.
proc ::valkey::wait_for_reply {fd} {
    if {![fconfigure $fd -blocking] || [chan pending input $fd] > 0} return
    set timer [after 10000 {set ::valkey::waited late}]
    fileevent $fd readable {set ::valkey::waited ready}
    vwait ::valkey::waited
    after cancel $timer
    fileevent $fd readable {}
    if {$::valkey::waited eq "late"} {
        error "no reply within 10 seconds"
    }
}
foreach reader {valkey_safe_read valkey_safe_gets} {
    set parameters [info args ::valkey::$reader]
    proc ::valkey::$reader $parameters "::valkey::wait_for_reply \$fd\n[info body ::valkey::$reader]"
}

# A test that fails can leave clients that wait, a script that runs, a memory limit or the client
# of the suite with replies not read yet, which disturbs the tests after it.
set ::suite_hello {}
proc suite_client_modes {} {
    if {[llength $::servers] == 0} {return {}}
    set id [string map {::valkey::valkeyHandle {}} [srv 0 client]]
    list $::valkey::deferred($id) $::valkey::readraw($id)
}
proc new_suite_client {modes} {
    set client [valkey [srv 0 host] [srv 0 port] 0 $::tls]
    catch {$client script kill}
    catch {$client config set maxmemory 0}
    $client close
    reconnect
    if {$::suite_hello ne ""} {original_r {*}$::suite_hello}
    lassign $modes deferred readraw
    [srv 0 client] deferred $deferred
    [srv 0 client] readraw $readraw
}
rename test original_test
proc test {args} {
    set last_client $::valkey::id
    set failed $::num_failed
    set modes [suite_client_modes]
    uplevel 1 [list original_test {*}$args]
    if {$::num_failed > $failed} {
        for {set id [expr {$last_client + 1}]} {$id <= $::valkey::id} {incr id} {
            set client ::valkey::valkeyHandle$id
            if {$client ne [srv 0 client] && ![catch {$client close}]} {
                # The file may close it again.
                proc $client {command args} {
                    if {$command ne "close"} {error "closed after a test that failed"}
                }
            }
        }
        catch {new_suite_client $modes}
    }
}
