"""Uses job queues of RQ."""

import subprocess
import sys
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
    # RQ counts in whole seconds, so this can be up to one second early.
    expect(time.time() - start >= 0.9, True)


worker = subprocess.Popen([sys.executable, '-c', WORK], stdout=sys.stderr, stderr=sys.stderr)
time.sleep(2)
if worker.poll() is None:
    check('many jobs', many)
    check('a job waits for another that is tried again', dependent)
    check('jobs that fail or die', failing)
    check('jobs for later', later)
    worker.terminate()
    worker.wait()
else:
    print('the worker starts\tit ended', flush=True)
check('done', lambda: None)
