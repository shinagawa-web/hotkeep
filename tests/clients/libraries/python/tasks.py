"""The tasks that the workers of Celery and RQ run."""

import os
import signal
import time

import redis
from celery import Celery

client = redis.Redis(decode_responses=True)
app = Celery('tasks', broker='redis://127.0.0.1/1', backend='redis://127.0.0.1/2')
app.conf.update(
    broker_connection_retry_on_startup=True,
    broker_transport_options={'visibility_timeout': 3, 'unacked_restore_interval': 1, 'unacked_restore_throttle': 1},
    task_acks_late=True,
    worker_prefetch_multiplier=1,
    result_expires=60,
)


@app.task
def add(first, second):
    return first + second


@app.task
def add_all(items):
    return sum(items)


@app.task(bind=True, max_retries=3)
def fail_twice(self):
    if self.request.retries < 2:
        raise self.retry(countdown=0.1)
    return self.request.retries


@app.task
def fail():
    raise ValueError('wrong')


@app.task
def note(key):
    client.rpush(key, time.time())


@app.task(queue='hanging')
def hang_once():
    if client.incr('hang') == 1:
        time.sleep(1000)
    return 'done'


def multiply(first, second):
    return first * second


def fail_until(key, count):
    if client.incr(key) < count:
        raise ValueError('not yet')
    return 'done'


def die():
    os.kill(os.getpid(), signal.SIGKILL)
