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


def subscribe():
    p = r.pubsub()
    p.subscribe('ch')
    first = p.get_message(timeout=2)
    r.publish('ch', 'hi')
    return [first['type'], p.get_message(timeout=2)['data']]


BYTES = bytes(range(256))
SCRIPT = "return redis.call('GET', KEYS[1])"
out('SET GET', lambda: [r.set('t1', 'v'), r.set('t1', 'w', get=True), r.get('t1')])
out('SET KEEPTTL TTL', lambda: [r.set('t2', 'v', ex=100), r.set('t2', 'w', keepttl=True), r.ttl('t2') > 0])
out('GETEX', lambda: [r.set('t3', 'v'), r.getex('t3', ex=100), r.ttl('t3') > 0])
out('GETDEL', lambda: [r.set('t4', 'v'), r.getdel('t4'), r.getdel('t4')])
out('SETRANGE APPEND STRLEN', lambda: [r.set('t5', 'hello'), r.setrange('t5', 1, 'XX'), r.append('t5', '!'), r.strlen('t5')])
out('INCRBY DECRBY', lambda: [r.incrby('t6', 5), r.decrby('t6', 2)])
out('MSETNX', lambda: [r.msetnx({'t7': 1, 't8': 2}), r.msetnx({'t7': 1})])
out('SETEX PTTL', lambda: [r.setex('t9', 100, 'v'), r.pttl('t9') > 0])
out('binary value', lambda: [connect(6379).set('t10', BYTES), connect(6379).get('t10') == BYTES])
out('empty value', lambda: [r.set('t11', ''), r.get('t11')])
out('value with spaces', lambda: [r.set('t12', 'a b\r\nc'), r.get('t12')])
out('EXPIRE NX', lambda: [r.set('t13', 'v'), r.expire('t13', 100, nx=True), r.expire('t13', 100, nx=True)])
out('EXPIRETIME PERSIST', lambda: [r.set('t14', 'v'), r.expireat('t14', 4000000000), r.expiretime('t14'), r.persist('t14'), r.ttl('t14')])
out('DEL UNLINK EXISTS', lambda: [r.mset({'t15': 1, 't16': 2}), r.exists('t15', 't16'), r.delete('t15'), r.unlink('t16')])
out('COPY TYPE', lambda: [r.set('t17', 'v'), r.copy('t17', 't18'), r.type('t18'), r.type('none')])
out('RENAMENX TOUCH', lambda: [r.set('t19', 'v'), r.renamenx('t19', 't20'), r.touch('t20')])
out('KEYS', lambda: sorted(r.keys('t1?')))
out('OBJECT', lambda: [r.set('t21', '12'), r.object('encoding', 't21')])
out('SORT', lambda: [r.rpush('t22', 3, 1, 2), r.sort('t22', start=0, num=2, desc=True)])
out('HMGET HSETNX', lambda: [r.hset('h1', 'a', 1), r.hsetnx('h1', 'a', 2), r.hmget('h1', ['a', 'z'])])
out('HGET HEXISTS HLEN HDEL', lambda: [r.hset('h2', 'a', 1), r.hget('h2', 'z'), r.hexists('h2', 'a'), r.hlen('h2'), r.hdel('h2', 'a')])
out('HINCRBY HINCRBYFLOAT', lambda: [r.hincrby('h3', 'a', 5), r.hincrbyfloat('h3', 'b', 1.5)])
out('HKEYS HVALS', lambda: [r.hset('h4', 'a', 1), r.hkeys('h4'), r.hvals('h4')])
out('HRANDFIELD', lambda: [r.hset('h5', 'a', 1), r.hrandfield('h5', 1, withvalues=True)])
out('HEXPIRE HTTL', lambda: [r.hset('h6', 'a', 1), r.hexpire('h6', 100, 'a'), r.httl('h6', 'a')[0] > 0])
out('HGETDEL', lambda: [r.hset('h7', 'a', 1), r.hgetdel('h7', 'a')])
out('LPUSH LPOP RPOP', lambda: [r.lpush('l1', 'a', 'b', 'c'), r.lpop('l1', 2), r.rpop('l1'), r.rpop('l1')])
out('LINDEX LSET LINSERT', lambda: [r.rpush('l2', 'a', 'c'), r.linsert('l2', 'BEFORE', 'c', 'b'), r.lset('l2', 0, 'x'), r.lindex('l2', 0)])
out('LTRIM LLEN', lambda: [r.rpush('l3', 'a', 'b'), r.ltrim('l3', 0, 0), r.llen('l3')])
out('LMOVE', lambda: [r.rpush('l4', 'a'), r.lmove('l4', 'l5', 'LEFT', 'RIGHT')])
out('LPOS', lambda: [r.rpush('l6', 'a', 'b', 'a'), r.lpos('l6', 'a', rank=2)])
out('LMPOP', lambda: [r.rpush('l7', 'a', 'b'), r.lmpop(1, 'l7', direction='LEFT', count=2)])
out('SISMEMBER SMISMEMBER', lambda: [r.sadd('s1', 'a'), r.sismember('s1', 'a'), r.smismember('s1', ['a', 'z'])])
out('SREM SCARD', lambda: [r.sadd('s2', 'a', 'b'), r.srem('s2', 'a'), r.scard('s2')])
out('SUNION SDIFF', lambda: [r.sadd('s3', 'a', 'b'), r.sadd('s4', 'b'), sorted(r.sunion('s3', 's4')), sorted(r.sdiff('s3', 's4'))])
out('SINTERSTORE', lambda: r.sinterstore('s5', 's3', 's4'))
out('SINTERCARD', lambda: r.sintercard(2, ['s3', 's4']))
out('SMOVE', lambda: [r.sadd('s6', 'a'), r.smove('s6', 's7', 'a')])
out('SPOP SRANDMEMBER', lambda: [r.sadd('s8', 'a'), r.srandmember('s8'), sorted(r.spop('s8', 5)), r.spop('s8')])
out('SSCAN', lambda: sorted(r.sscan_iter('s3')))
out('ZADD GT CH', lambda: [r.zadd('z1', {'a': 1}), r.zadd('z1', {'a': 3}, gt=True, ch=True)])
out('ZADD INCR', lambda: r.zadd('z1', {'a': 2.5}, incr=True))
out('ZSCORE ZMSCORE', lambda: [r.zscore('z1', 'a'), r.zscore('z1', 'z'), r.zmscore('z1', ['a', 'z'])])
out('ZINCRBY', lambda: r.zincrby('z2', 1.5, 'a'))
out('ZRANGE BYSCORE', lambda: [r.zadd('z3', {'a': 1, 'b': 2, 'c': 3}), r.zrange('z3', 1, 3, byscore=True, offset=0, num=1)])
out('ZRANGEBYSCORE', lambda: r.zrangebyscore('z3', '-inf', '+inf', withscores=True))
out('ZRANK ZCOUNT ZCARD', lambda: [r.zrank('z3', 'b'), r.zrank('z3', 'z'), r.zcount('z3', 1, 2), r.zcard('z3')])
out('ZUNION', lambda: r.zunion(['z3', 'z2'], withscores=True))
out('ZINTERSTORE', lambda: [r.zinterstore('z4', {'z3': 2, 'z2': 3}), r.zscore('z4', 'a')])
out('ZDIFF', lambda: r.zdiff(['z3', 'z2']))
out('ZRANGESTORE', lambda: r.zrangestore('z5', 'z3', 0, -1))
out('ZSCAN', lambda: sorted(r.zscan_iter('z3')))
out('ZPOPMIN ZPOPMAX', lambda: [r.zpopmin('z3'), r.zpopmax('z3', 2)])
out('ZMPOP', lambda: r.zmpop(1, ['z5'], min=True))
out('ZREM ZREMRANGEBYSCORE', lambda: [r.zadd('z6', {'a': 1, 'b': 2}), r.zrem('z6', 'a'), r.zremrangebyscore('z6', 0, 9)])
out('PING ECHO', lambda: [r.ping(), r.echo('hi')])
out('DBSIZE TIME INFO', lambda: [r.dbsize() > 0, r.time()[0] > 0, 'used_memory' in r.info()])
out('CONFIG', lambda: sorted(r.config_get('maxmemory')))
out('EVAL', lambda: [r.set('e1', 'v'), r.eval(SCRIPT, 1, 'e1')])
out('EVALSHA', lambda: r.register_script(SCRIPT)(keys=['e1']))
out('BLPOP BRPOP', lambda: [r.rpush('b1', 'a', 'b'), r.blpop('b1', 1), r.brpop('b1', 1)])
out('BZPOPMIN', lambda: [r.zadd('b2', {'a': 1}), r.bzpopmin('b2', 1)])
out('SUBSCRIBE PUBLISH', subscribe)
out('XADD XRANGE', lambda: [r.xadd('x1', {'a': 1}, id='1-1'), r.xrange('x1')])
out('XREADGROUP', lambda: [r.xgroup_create('x1', 'g', id='0'), r.xreadgroup('g', 'c', {'x1': '>'})])
out('SETBIT BITCOUNT', lambda: [r.setbit('b3', 7, 1), r.bitcount('b3')])
out('PFADD PFCOUNT', lambda: [r.pfadd('p1', 'a', 'b'), r.pfcount('p1')])
out('GEOADD GEODIST', lambda: [r.geoadd('g1', (13, 38, 'a', 15, 37, 'b')), r.geodist('g1', 'a', 'b', 'km')])
out('flushdb', lambda: r.flushdb())

connection = r.connection_pool.get_connection()


def send(words):
    connection.send_command(*words)
    reply = connection.read_response()
    return sorted(reply) if isinstance(reply, set) else reply


for line in open('/clients/commands.txt'):
    name, command = line.rstrip('\n').split('\t')
    out(name, lambda: send(command.split()))
