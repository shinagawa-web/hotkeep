"""Uses a cluster while slots move and servers change or stop, and a server that starts again."""

import socket
import threading
import time

import redis
from redis.cluster import LoadBalancingStrategy, RedisCluster

PORTS = range(7001, 7007)
ERRORS = (redis.RedisError, OSError, AssertionError)


def check(name, call):
    try:
        call()
        result = 'ok'
    except Exception as error:
        result = f'{type(error).__name__}: {error}'.replace('\n', '~')
    print(f'{name}\t{result}', flush=True)


def expect(actual, expected):
    if actual != expected:
        raise AssertionError(f'{actual!r} instead of {expected!r}')


def until(call, seconds=30):
    end = time.monotonic() + seconds
    while True:
        try:
            return call()
        except ERRORS:
            if time.monotonic() > end:
                raise
            time.sleep(0.1)


def ask(port, *words):
    with redis.Redis(port=port, decode_responses=True, socket_timeout=10) as client:
        return client.execute_command(*words)


def shut_down(port):
    with socket.create_connection(('127.0.0.1', port), 10) as connection:
        connection.sendall(b'SHUTDOWN NOSAVE\r\n')
        while connection.recv(1000):
            pass


def find_servers(slot, asked=None):
    """The primary of a slot, one of its replicas and another primary, each as (id, port)."""
    for port in [asked] if asked else PORTS:
        try:
            lines = [line.split() for line in ask(port, 'CLUSTER', 'NODES').splitlines()]
            break
        except ERRORS:
            continue
    alive = [line for line in lines if 'fail' not in line[2]]
    server = {line[0]: (line[0], int(line[1].split('@')[0].split(':')[1])) for line in alive}
    owner = other = None
    for line in alive:
        ranges = [part.split('-') for part in line[8:] if not part.startswith('[')]
        if any(int(part[0]) <= slot <= int(part[-1]) for part in ranges):
            owner = line[0]
        elif ranges:
            other = line[0]
    replica = next((line[0] for line in alive if line[3] == owner), None)
    return server.get(owner), server.get(replica), server.get(other)


def under_load(client, key, disturb):
    acknowledged = 0
    stop = threading.Event()

    def work():
        nonlocal acknowledged
        while not stop.is_set():
            try:
                client.incr(key)
                acknowledged += 1
            except ERRORS:
                time.sleep(0.01)

    def expect_more(than):
        if acknowledged <= than:
            raise AssertionError(f'no write succeeds, {acknowledged} did before')

    worker = threading.Thread(target=work)
    worker.start()
    try:
        until(lambda: expect_more(100))
        disturb()
        before = acknowledged
        until(lambda: expect_more(before + 100))
    finally:
        stop.set()
        worker.join()
    value = int(until(lambda: client.get(key)))
    if value < acknowledged:
        raise AssertionError(f'{acknowledged} writes were acknowledged, {value} are left')


cluster = RedisCluster(host='127.0.0.1', port=7001, decode_responses=True)


def use_all_servers():
    for number in range(300):
        cluster.set(f'key:{number}', number)
    for number in range(300):
        expect(cluster.get(f'key:{number}'), str(number))


def pipeline():
    pipe = cluster.pipeline()
    for number in range(100):
        pipe.incr(f'pipe:{number}')
    expect(pipe.execute(), [1] * 100)


def transaction():
    pipe = cluster.pipeline(transaction=True)
    pipe.set('{t}:a', 1)
    pipe.incr('{t}:a')
    expect(pipe.execute()[1], 2)


def read_from_replicas():
    if not find_servers(0)[1]:
        raise AssertionError('there is no replica')
    reader = RedisCluster(host='127.0.0.1', port=7001, decode_responses=True, load_balancing_strategy=LoadBalancingStrategy.ROUND_ROBIN)
    for number in range(300):
        until(lambda: expect(reader.get(f'key:{number}'), str(number)), 5)


def move_slot():
    for number in range(200):
        cluster.set(f'{{m}}:{number}', number)
    slot = ask(7001, 'CLUSTER', 'KEYSLOT', '{m}')
    (source_id, source), _, (target_id, target) = find_servers(slot)

    def move():
        ask(target, 'CLUSTER', 'SETSLOT', slot, 'IMPORTING', source_id)
        ask(source, 'CLUSTER', 'SETSLOT', slot, 'MIGRATING', target_id)
        while keys := ask(source, 'CLUSTER', 'GETKEYSINSLOT', slot, 10):
            ask(source, 'MIGRATE', '127.0.0.1', target, '', 0, 5000, 'KEYS', *keys)
        ask(target, 'CLUSTER', 'SETSLOT', slot, 'NODE', target_id)
        ask(source, 'CLUSTER', 'SETSLOT', slot, 'NODE', target_id)

    under_load(cluster, '{m}:count', move)
    expect(find_servers(slot, target)[0][1], target)
    for number in range(200):
        expect(until(lambda: cluster.get(f'{{m}}:{number}')), str(number))


def fail_over():
    slot = ask(7001, 'CLUSTER', 'KEYSLOT', '{f}')
    _, (_, replica), _ = find_servers(slot)

    def change():
        expect(ask(replica, 'CLUSTER', 'FAILOVER'), 'OK')
        until(lambda: expect(find_servers(slot, replica)[0][1], replica))

    under_load(cluster, '{f}:count', change)


def lose_primary():
    slot = ask(7001, 'CLUSTER', 'KEYSLOT', '{k}')
    (_, primary), (_, replica), _ = find_servers(slot)
    for number in range(50):
        cluster.set(f'{{k}}:{number}', number)
    until(lambda: expect(ask(replica, 'DBSIZE'), ask(primary, 'DBSIZE')))
    shut_down(primary)
    until(lambda: cluster.set('{k}:after', 1))
    for number in range(50):
        expect(until(lambda: cluster.get(f'{{k}}:{number}')), str(number))


def many_threads():
    client = redis.Redis()

    def work():
        for _ in range(200):
            client.incr('threads')

    threads = [threading.Thread(target=work) for _ in range(50)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    expect(client.get('threads'), b'10000')


def reconnect():
    client = redis.Redis(decode_responses=True)
    subscriber = client.pubsub(ignore_subscribe_messages=True)
    subscriber.subscribe('news')
    client.set('before', 1)
    shut_down(6379)
    until(lambda: client.set('after', 2))
    expect(client.mget('before', 'after'), [None, '2'])

    def receive():
        client.publish('news', 'hello')
        message = subscriber.get_message(timeout=0.5)
        expect(message and message['data'], 'hello')

    until(receive)


check('keys on all servers', use_all_servers)
check('pipeline', pipeline)
check('transaction', transaction)
check('reads from replicas', read_from_replicas)
check('writes while a slot moves', move_slot)
check('writes during a failover', fail_over)
check('a primary is lost', lose_primary)
check('50 threads', many_threads)
check('the server starts again', reconnect)
check('done', lambda: None)
