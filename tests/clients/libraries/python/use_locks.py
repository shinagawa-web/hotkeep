"""Uses the locks of redis-py."""

import threading
import time

import redis

from common import check, expect

connection = redis.Redis()


def locks():
    counts = {'count': 0, 'inside': 0, 'most': 0}

    def work():
        for _ in range(5):
            with connection.lock('lock', timeout=10, sleep=0.005):
                counts['inside'] += 1
                counts['most'] = max(counts['most'], counts['inside'])
                before = counts['count']
                time.sleep(0.002)
                counts['count'] = before + 1
                counts['inside'] -= 1

    threads = [threading.Thread(target=work) for _ in range(20)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    expect([counts['most'], counts['count']], [1, 100])


def lost_locks():
    first = connection.lock('short', timeout=0.5)
    second = connection.lock('short', timeout=5)
    expect([first.acquire(blocking=False), second.acquire(blocking=False)], [True, False])
    first.extend(0.5)
    time.sleep(0.7)
    expect(second.acquire(blocking=False), False)
    time.sleep(0.5)
    expect(second.acquire(blocking=False), True)
    try:
        first.release()
    except redis.exceptions.LockError:
        second.release()
        return
    raise AssertionError('a lost lock was released')


check('one at a time', locks)
check('locks that expire', lost_locks)
check('done', lambda: None)
