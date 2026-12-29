# Loaded by the test suite of Valkey. Changes only what the suite needs to run on hotkeep.

# A CONFIG SET or DEBUG outside of a test that the server refuses would stop the rest of the file.
# Inside of a test it still fails the test.
rename r original_r
proc r {args} {
    if {$::cur_test eq "" && [regexp -nocase {^(config set|debug) } $args]} {
        catch {uplevel 1 [list original_r {*}$args]} reply
        return $reply
    }
    if {$::cur_test eq "" && [string match -nocase "hello *" $args]} {
        set ::suite_hello $args
    }
    uplevel 1 [list original_r {*}$args]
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
