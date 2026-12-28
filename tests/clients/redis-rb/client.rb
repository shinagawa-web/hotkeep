require 'redis'

PASSWORD = ARGV[0]

def out(name)
  text = begin
    yield.inspect
  rescue StandardError => error
    "ERR: #{error.message}"
  end
  puts name + "\t" + text.gsub("\n", '~')
end

def connect(port, **options) = Redis.new(host: '127.0.0.1', port: port, **options)

r = connect(6379)
out('set ex nx') { [r.set('m1', 'v', ex: 100, nx: true), r.set('m1', 'w', nx: true), r.get('m1')] }
out('mset mget') { [r.mset('m2', 1, 'm3', 2), r.mget('m2', 'm3', 'zz')] }
out('incrbyfloat') { r.incrbyfloat('n1', 1.5) }
out('getrange') { r.getrange('m1', 0, 0) }
out('hset hgetall') { [r.hset('m5', {'a'=>1, 'b'=>2}), r.hgetall('m5').sort] }
out('rpush lrange') { [r.rpush('m6', ['a', 'b']), r.lrange('m6', 0, -1)] }
out('lrem') { r.lrem('m6', 1, 'a') }
out('sadd smembers') { [r.sadd('m7', ['a', 'b']), r.smembers('m7').sort] }
out('sinter') { r.sinter('m7', 'm7').sort }
out('zadd zrange withscores') { [r.zadd('m8', [[1, 'a'], [2, 'b']]), r.zrange('m8', 0, -1, with_scores: true)] }
out('zrange desc') { r.zrange('m8', 0, -1, rev: true) }
out('scan iterate') { r.scan_each(match: 'm?', count: 1000).to_a.sort }
out('hscan iterate') { r.hscan_each('m5').to_a.sort }
out('pipeline') { r.pipelined{|x| x.set('m9', '1');x.incr('m9')} }
out('transaction') { r.multi{|x| x.set('m9', '1');x.incr('m9')} }
out('watch conflict') { r.watch('m9'){|c| connect(6379).set('m9', '5'); c.multi{|x| x.incr('m9')}} }
out('expireat ttl') { [r.expireat('m1', 4000000000), r.ttl('m1')>1000] }
out('rename') { r.rename('m2', 'm2b') }
out('connect db 1') { [connect(6379, db: 1).set('d1', 'x'), r.get('d1')] }
out('connect password') { connect(6380, password: PASSWORD).set('a', 'b') }
out('connect password db name') { connect(6380, password: PASSWORD, db: 2, id: 'n').set('a', 'b') }
out('connect no password') { connect(6380).get('a') }

BYTES = (0..255).to_a.pack('C*')
SCRIPT = "return redis.call('GET', KEYS[1])"

def subscribe
  found = []
  subscriber = connect(6379)
  subscriber.subscribe_with_timeout(2, 'ch') do |on|
    on.subscribe { connect(6379).publish('ch', 'hi') }
    on.message do |channel, text|
      found.push(channel, text)
      subscriber.unsubscribe('ch')
    end
  end
  found
end

out('SET GET') { [r.set('t1', 'v'), r.set('t1', 'w', get: true), r.get('t1')] }
out('SET KEEPTTL TTL') { [r.set('t2', 'v', ex: 100), r.set('t2', 'w', keepttl: true), r.ttl('t2')>0] }
out('GETEX') { [r.set('t3', 'v'), r.getex('t3', ex: 100), r.ttl('t3')>0] }
out('GETDEL') { [r.set('t4', 'v'), r.getdel('t4'), r.getdel('t4')] }
out('SETRANGE APPEND STRLEN') { [r.set('t5', 'hello'), r.setrange('t5', 1, 'XX'), r.append('t5', '!'), r.strlen('t5')] }
out('INCRBY DECRBY') { [r.incrby('t6', 5), r.decrby('t6', 2)] }
out('MSETNX') { [r.msetnx('t7', 1, 't8', 2), r.msetnx('t7', 1)] }
out('SETEX PTTL') { [r.setex('t9', 100, 'v'), r.pttl('t9')>0] }
out('binary value') { [r.set('t10', BYTES), r.get('t10').b == BYTES] }
out('empty value') { [r.set('t11', ''), r.get('t11')] }
out('value with spaces') { [r.set('t12', "a b\r\nc"), r.get('t12')] }
out('EXPIRE NX') { [r.set('t13', 'v'), r.expire('t13', 100, nx: true), r.expire('t13', 100, nx: true)] }
out('EXPIRETIME PERSIST') { [r.set('t14', 'v'), r.expireat('t14', 4000000000), r.expiretime('t14'), r.persist('t14'), r.ttl('t14')] }
out('DEL UNLINK EXISTS') { [r.mset('t15', 1, 't16', 2), r.exists('t15', 't16'), r.del('t15'), r.unlink('t16')] }
out('COPY TYPE') { [r.set('t17', 'v'), r.copy('t17', 't18'), r.type('t18'), r.type('none')] }
out('RENAMENX TOUCH') { [r.set('t19', 'v'), r.renamenx('t19', 't20'), r.touch('t20')] }
out('KEYS') { r.keys('t1?').sort }
out('OBJECT') { [r.set('t21', '12'), r.object(:encoding, 't21')] }
out('SORT') { [r.rpush('t22', [3, 1, 2]), r.sort('t22', limit: [0, 2], order: 'DESC')] }
out('HMGET HSETNX') { [r.hset('h1', 'a', 1), r.hsetnx('h1', 'a', 2), r.hmget('h1', 'a', 'z')] }
out('HGET HEXISTS HLEN HDEL') { [r.hset('h2', 'a', 1), r.hget('h2', 'z'), r.hexists('h2', 'a'), r.hlen('h2'), r.hdel('h2', 'a')] }
out('HINCRBY HINCRBYFLOAT') { [r.hincrby('h3', 'a', 5), r.hincrbyfloat('h3', 'b', 1.5)] }
out('HKEYS HVALS') { [r.hset('h4', 'a', 1), r.hkeys('h4'), r.hvals('h4')] }
out('HRANDFIELD') { [r.hset('h5', 'a', 1), r.hrandfield('h5', 1, with_values: true)] }
out('HEXPIRE HTTL') { [r.hset('h6', 'a', 1), r.hexpire('h6', 100, 'a'), r.httl('h6', 'a')[0]>0] }
out('LPUSH LPOP RPOP') { [r.lpush('l1', ['a', 'b', 'c']), r.lpop('l1', 2), r.rpop('l1'), r.rpop('l1')] }
out('LINDEX LSET LINSERT') { [r.rpush('l2', ['a', 'c']), r.linsert('l2', 'BEFORE', 'c', 'b'), r.lset('l2', 0, 'x'), r.lindex('l2', 0)] }
out('LTRIM LLEN') { [r.rpush('l3', ['a', 'b']), r.ltrim('l3', 0, 0), r.llen('l3')] }
out('LMOVE') { [r.rpush('l4', 'a'), r.lmove('l4', 'l5', 'LEFT', 'RIGHT')] }
out('LPOS') { [r.rpush('l6', ['a', 'b', 'a']), r.lpos('l6', 'a', rank: 2)] }
out('LMPOP') { [r.rpush('l7', ['a', 'b']), r.lmpop('l7', modifier: 'LEFT', count: 2)] }
out('SISMEMBER SMISMEMBER') { [r.sadd('s1', 'a'), r.sismember('s1', 'a'), r.smismember('s1', 'a', 'z')] }
out('SREM SCARD') { [r.sadd('s2', ['a', 'b']), r.srem('s2', 'a'), r.scard('s2')] }
out('SUNION SDIFF') { [r.sadd('s3', ['a', 'b']), r.sadd('s4', 'b'), r.sunion('s3', 's4').sort, r.sdiff('s3', 's4')] }
out('SINTERSTORE') { r.sinterstore('s5', 's3', 's4') }
out('SMOVE') { [r.sadd('s6', 'a'), r.smove('s6', 's7', 'a')] }
out('SPOP SRANDMEMBER') { [r.sadd('s8', 'a'), r.srandmember('s8'), r.spop('s8', 5), r.spop('s8')] }
out('SSCAN') { r.sscan_each('s3').to_a.sort }
out('ZADD GT CH') { [r.zadd('z1', 1, 'a'), r.zadd('z1', 3, 'a', gt: true, ch: true)] }
out('ZADD INCR') { r.zadd('z1', 2.5, 'a', incr: true) }
out('ZSCORE ZMSCORE') { [r.zscore('z1', 'a'), r.zscore('z1', 'z'), r.zmscore('z1', 'a', 'z')] }
out('ZINCRBY') { r.zincrby('z2', 1.5, 'a') }
out('ZRANGE BYSCORE') { [r.zadd('z3', [[1, 'a'], [2, 'b'], [3, 'c']]), r.zrange('z3', 1, 3, by_score: true, limit: [0, 1])] }
out('ZRANGEBYSCORE') { r.zrangebyscore('z3', '-inf', '+inf', with_scores: true) }
out('ZRANK ZCOUNT ZCARD') { [r.zrank('z3', 'b'), r.zrank('z3', 'z'), r.zcount('z3', 1, 2), r.zcard('z3')] }
out('ZUNION') { r.zunion('z3', 'z2', with_scores: true) }
out('ZINTERSTORE') { [r.zinterstore('z4', ['z3', 'z2'], weights: [2, 3]), r.zscore('z4', 'a')] }
out('ZDIFF') { r.zdiff('z3', 'z2') }
out('ZRANGESTORE') { r.zrangestore('z5', 'z3', 0, -1) }
out('ZSCAN') { r.zscan_each('z3').to_a }
out('ZPOPMIN ZPOPMAX') { [r.zpopmin('z3'), r.zpopmax('z3', 2)] }
out('ZMPOP') { r.zmpop('z5') }
out('ZREM ZREMRANGEBYSCORE') { [r.zadd('z6', [[1, 'a'], [2, 'b']]), r.zrem('z6', 'a'), r.zremrangebyscore('z6', 0, 9)] }
out('PING ECHO') { [r.ping, r.echo('hi')] }
out('DBSIZE TIME INFO') { [r.dbsize>0, r.time[0]>0, r.info.key?('used_memory')] }
out('CONFIG') { r.config(:get, 'maxmemory').keys }
out('EVAL') { [r.set('e1', 'v'), r.eval(SCRIPT, ['e1'])] }
out('EVALSHA') { r.evalsha(r.script(:load, SCRIPT), ['e1']) }
out('BLPOP BRPOP') { [r.rpush('b1', ['a', 'b']), r.blpop('b1', timeout: 1), r.brpop('b1', timeout: 1)] }
out('BZPOPMIN') { [r.zadd('b2', 1, 'a'), r.bzpopmin('b2', timeout: 1)] }
out('SUBSCRIBE PUBLISH') { subscribe }
out('XADD XRANGE') { [r.xadd('x1', {'a'=>1}, id: '1-1'), r.xrange('x1')] }
out('XREADGROUP') { [r.xgroup(:create, 'x1', 'g', '0'), r.xreadgroup('g', 'c', 'x1', '>')] }
out('SETBIT BITCOUNT') { [r.setbit('b3', 7, 1), r.bitcount('b3')] }
out('PFADD PFCOUNT') { [r.pfadd('p1', ['a', 'b']), r.pfcount('p1')] }
out('GEOADD GEODIST') { [r.geoadd('g1', 13, 38, 'a', 15, 37, 'b'), r.geodist('g1', 'a', 'b', 'km')] }
out('flushdb') { r.flushdb }

File.readlines('/clients/commands.txt', chomp: true).each do |line|
  name, command = line.split("\t")
  out(name) { r.call(*command.split(' ')) }
end
