"""Uses job queues of RQ and the locks of redis-py."""

import subprocess
import sys
import threading
import time
from datetime import timedelta

import redis
from rq import Queue, Retry
from rq.registry import FailedJobRegistry, FinishedJobRegistry, ScheduledJobRegistry

import tasks
from common import check, expect, until

connection = redis.Redis()
queue = Queue(connection=connection)
WORK = "import redis; from rq import Queue, Worker; c = redis.Redis(); Worker([Queue('high', connection=c), Queue(connection=c)], connection=c).work(with_scheduler=True)"


def finished(job):
    until(lambda: expect(job.get_status(refresh=True).value, 'finished'))
    return job.return_value(refresh=True)


def many():
    jobs = [queue.enqueue(tasks.multiply, number, 2) for number in range(50)]
    expect([finished(job) for job in jobs], [number * 2 for number in range(50)])
    expect(FinishedJobRegistry(queue=queue).count, 50)


def dependent():
    first = queue.enqueue(tasks.fail_until, 'first', 3, retry=Retry(max=3))
    second = queue.enqueue(tasks.multiply, 3, 4, depends_on=first)
    expect([finished(second), first.get_status(refresh=True).value], [12, 'finished'])


def failing():
    jobs = [queue.enqueue(tasks.fail_until, 'never', 100), queue.enqueue(tasks.die)]
    for job in jobs:
        until(lambda: expect(job.get_status(refresh=True).value, 'failed'))
    failed = FailedJobRegistry(queue=queue)
    expect(sorted(failed.get_job_ids()), sorted(job.id for job in jobs))
    connection.set('never', 100)
    failed.requeue(jobs[0].id)
    expect(finished(jobs[0]), 'done')


def later():
    start = time.time()
    job = queue.enqueue_in(timedelta(seconds=2), tasks.multiply, 5, 5)
    expect(ScheduledJobRegistry(queue=queue).count, 1)
    expect(finished(job), 25)
    expect(time.time() - start >= 1.5, True)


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


worker = subprocess.Popen([sys.executable, '-c', WORK], stdout=sys.stderr, stderr=sys.stderr)
time.sleep(2)
if worker.poll() is None:
    check('RQ: many jobs', many)
    check('RQ: a job waits for another that is tried again', dependent)
    check('RQ: jobs that fail or die', failing)
    check('RQ: jobs for later', later)
    worker.terminate()
    worker.wait()
else:
    print('RQ: the worker starts\tit ended', flush=True)
check('redis-py: locks', locks)
check('redis-py: locks that expire', lost_locks)
check('done', lambda: None)
