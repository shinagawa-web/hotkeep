"""Uses Celery with its broker and its results on the server."""

import subprocess
import sys
import time

from celery import chain, chord, group

import tasks
from common import check, expect, until


def start_worker(name, queue):
    command = ['-m', 'celery', '-A', 'tasks', 'worker', '-c', '4', '-n', name, '-Q', queue, '-l', 'warning']
    return subprocess.Popen([sys.executable, *command], stdout=sys.stderr, start_new_session=True)


def many():
    results = [tasks.add.delay(number, 1) for number in range(300)]
    expect([result.get(timeout=30) for result in results], [number + 1 for number in range(300)])


def together():
    expect(group(tasks.add.s(number, number) for number in range(20))().get(timeout=20), [number * 2 for number in range(20)])
    expect(chain(tasks.add.s(1, 2), tasks.add.s(4), tasks.add.s(8))().get(timeout=20), 15)
    expect(chord((tasks.add.s(number, 1) for number in range(30)), tasks.add_all.s())().get(timeout=20), 465)


def again():
    expect(tasks.fail_twice.delay().get(timeout=20), 2)
    result = tasks.fail.delay()
    expect(repr(result.get(timeout=20, propagate=False)), "ValueError('wrong')")
    expect(result.state, 'FAILURE')


def later():
    start = time.time()
    tasks.note.apply_async(('later',), countdown=1)
    until(lambda: expect(tasks.client.llen('later'), 1))
    expect(float(tasks.client.lindex('later', 0)) - start >= 1, True)


def revoked():
    result = tasks.note.apply_async(('revoked',), countdown=2)
    until(lambda: expect(len(tasks.app.control.revoke(result.id, reply=True, timeout=1)), 1))
    time.sleep(3)
    expect(tasks.client.exists('revoked'), 0)


def killed():
    first = start_worker('first', 'hanging')
    result = tasks.hang_once.delay()
    until(lambda: expect(tasks.client.get('hang'), '1'))
    subprocess.run(['sh', '-c', f'kill -9 -{first.pid}'], check=True)
    first.wait()
    second = start_worker('second', 'hanging')
    try:
        expect(result.get(timeout=40), 'done')
    finally:
        second.terminate()
        second.wait()


worker = start_worker('main', 'celery')
check('workers answer', lambda: until(lambda: expect(len(tasks.app.control.ping(timeout=1)), 1), 30))
if worker.poll() is not None:
    sys.exit('the worker ended')
check('many tasks', many)
check('groups, chains and chords', together)
check('tasks that fail', again)
check('tasks for later', later)
check('revoked tasks', revoked)
check('the task of a killed worker is done by another', killed)
worker.terminate()
worker.wait()
check('done', lambda: None)
