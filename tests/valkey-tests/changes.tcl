# Loaded by the test suite of Valkey. Changes only what the suite needs to run on hotkeep.

# A CONFIG SET outside of a test that the server refuses would stop the rest of the file.
# Inside of a test it still fails the test.
rename r original_r
proc r {args} {
    if {$::cur_test eq "" && [string match -nocase "config set *" $args]} {
        catch {uplevel 1 [list original_r {*}$args]} reply
        return $reply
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

# A test that fails can leave a client that waits, which disturbs the tests after it.
rename test original_test
proc test {args} {
    set last_client $::valkey::id
    set failed $::num_failed
    uplevel 1 [list original_test {*}$args]
    if {$::num_failed > $failed} {
        for {set id [expr {$last_client + 1}]} {$id <= $::valkey::id} {incr id} {
            catch {::valkey::valkeyHandle$id close}
        }
    }
}
