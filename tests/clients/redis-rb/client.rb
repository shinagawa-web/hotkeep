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
out('flushdb') { r.flushdb }

File.readlines('/clients/commands.txt', chomp: true).each do |line|
  name, command = line.split("\t")
  out(name) { r.call(*command.split(' ')) }
end
