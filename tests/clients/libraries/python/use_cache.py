"""Uses the cache inside of valkey-py, which the server tells about changes."""

import time

import valkey
from valkey.cache import CacheConfig

from common import check, expect, until

cached = valkey.Valkey(protocol=3, decode_responses=True, cache_config=CacheConfig())
other = valkey.Valkey(decode_responses=True)


def reads():
    stats = other.info('stats')
    return stats['keyspace_hits'] + stats['keyspace_misses']


def sees(key, expected):
    until(lambda: expect(cached.get(key), expected))


def kept_values():
    other.set('kept', 'one')
    expect(cached.get('kept'), 'one')
    before = reads()
    for _ in range(100):
        expect(cached.get('kept'), 'one')
    expect(reads() - before, 0)


def changes():
    other.set('changed', 0)
    for number in range(50):
        sees('changed', str(number))
        other.incr('changed')
    other.delete('changed')
    sees('changed', None)


def expiry():
    other.set('short', 'one', px=300)
    expect(cached.get('short'), 'one')
    time.sleep(0.5)
    sees('short', None)


def flushes():
    other.set('flushed', 'one')
    expect(cached.get('flushed'), 'one')
    other.flushall()
    sees('flushed', None)


check('values are kept in the client', kept_values)
check('changes of others are seen', changes)
check('ended keys are seen', expiry)
check('FLUSHALL is seen', flushes)
check('done', lambda: None)
