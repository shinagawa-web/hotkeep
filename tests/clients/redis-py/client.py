import sys

import redis

password = sys.argv[1]
r = redis.Redis(host='127.0.0.1', port=6379, decode_responses=True)


def out(name, call):
    try:
        text = repr(call())
    except Exception as error:
        text = 'ERR: ' + str(error)
    print(name + '\t' + text.replace('\n', '~'))


def connect(port, **options):
    return redis.Redis(host='127.0.0.1', port=port, **options)


def watch_conflict():
    pipe = r.pipeline()
    pipe.watch('m9')
    r.set('m9', '5')
    pipe.multi()
    pipe.incr('m9')
    return pipe.execute()


out('set ex nx', lambda: [r.set('m1', 'v', ex=100, nx=True), r.set('m1', 'w', nx=True), r.get('m1')])
out('mset mget', lambda: [r.mset({'m2': 1, 'm3': 2}), r.mget('m2', 'm3', 'zz')])
out('incrbyfloat', lambda: r.incrbyfloat('n1', 1.5))
out('getrange', lambda: r.getrange('m1', 0, 0))
out('hset hgetall', lambda: [r.hset('m5', mapping={'a': 1, 'b': 2}), r.hgetall('m5')])
out('rpush lrange', lambda: [r.rpush('m6', 'a', 'b'), r.lrange('m6', 0, -1)])
out('lrem', lambda: r.lrem('m6', 1, 'a'))
out('sadd smembers', lambda: [r.sadd('m7', 'a', 'b'), sorted(r.smembers('m7'))])
out('sinter', lambda: sorted(r.sinter('m7', 'm7')))
out('zadd zrange withscores', lambda: [r.zadd('m8', {'a': 1, 'b': 2}), r.zrange('m8', 0, -1, withscores=True)])
out('zrange desc', lambda: r.zrange('m8', 0, -1, desc=True))
out('scan iterate', lambda: sorted(r.scan_iter('m?', count=1000)))
out('hscan iterate', lambda: sorted(r.hscan_iter('m5')))
out('pipeline', lambda: r.pipeline(transaction=False).set('m9', '1').incr('m9').execute())
out('transaction', lambda: r.pipeline().set('m9', '1').incr('m9').execute())
out('watch conflict', watch_conflict)
out('expireat ttl', lambda: [r.expireat('m1', 4000000000), r.ttl('m1') > 1000])
out('rename', lambda: r.rename('m2', 'm2b'))
out('connect db 1', lambda: [connect(6379, db=1).set('d1', 'x'), r.get('d1')])
out('connect password', lambda: connect(6380, password=password).set('a', 'b'))
out('connect password db name', lambda: connect(6380, password=password, db=2, client_name='n').set('a', 'b'))
out('connect no password', lambda: connect(6380).get('a'))
out('flushdb', lambda: r.flushdb())

connection = r.connection_pool.get_connection()


def send(words):
    connection.send_command(*words)
    reply = connection.read_response()
    return sorted(reply) if isinstance(reply, set) else reply


for line in open('/clients/commands.txt'):
    name, command = line.rstrip('\n').split('\t')
    out(name, lambda: send(command.split()))
