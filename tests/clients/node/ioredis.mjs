import Redis from 'ioredis';
import {PASSWORD, out, sendAll} from './common.mjs';

const connect = async (port, options) => {
  const client = new Redis({host: '127.0.0.1', port, retryStrategy: null, maxRetriesPerRequest: 1, ...options});
  client.on('error', () => {});
  return client;
};
const r = await connect(6379, {});

await out('set ex nx', async () => [await r.set('m1', 'v', 'EX', 100, 'NX'), await r.set('m1', 'w', 'NX'), await r.get('m1')]);
await out('mset mget', async () => [await r.mset({m2:1, m3:2}), await r.mget('m2', 'm3', 'zz')]);
await out('incrbyfloat', () => r.incrbyfloat('n1', 1.5));
await out('getrange', () => r.getrange('m1', 0, 0));
await out('hset hgetall', async () => [await r.hset('m5', {a:1, b:2}), await r.hgetall('m5')]);
await out('rpush lrange', async () => [await r.rpush('m6', 'a', 'b'), await r.lrange('m6', 0, -1)]);
await out('lrem', () => r.lrem('m6', 1, 'a'));
await out('sadd smembers', async () => [await r.sadd('m7', 'a', 'b'), (await r.smembers('m7')).sort()]);
await out('sinter', async () => (await r.sinter('m7', 'm7')).sort());
await out('zadd zrange withscores', async () => [await r.zadd('m8', 1, 'a', 2, 'b'), await r.zrange('m8', 0, -1, 'WITHSCORES')]);
await out('zrange desc', () => r.zrevrange('m8', 0, -1));
await out('scan iterate', async () => {const found=[];for await(const keys of r.scanStream({match:'m?', count:1000}))found.push(...keys);return found.sort()});
await out('hscan iterate', async () => {const found=[];for await(const fields of r.hscanStream('m5'))found.push(...fields);return found.sort()});
await out('pipeline', () => r.pipeline().set('m9', '1').incr('m9').exec());
await out('transaction', () => r.multi().set('m9', '1').incr('m9').exec());
await out('watch conflict', async () => {await r.watch('m9');const o=await connect(6379, {});await o.set('m9', '5');const x=await r.multi().incr('m9').exec();return x});
await out('expireat ttl', async () => [await r.expireat('m1', 4000000000), await r.ttl('m1')>1000]);
await out('rename', () => r.rename('m2', 'm2b'));
await out('connect db 1', async () => {const o=await connect(6379, {db:1});return[await o.set('d1', 'x'), await r.get('d1')]});
await out('connect password', async () => (await connect(6380, {password:PASSWORD})).set('a', 'b'));
await out('connect password db name', async () => (await connect(6380, {password:PASSWORD, db:2, connectionName:'n'})).set('a', 'b'));
await out('connect no password', async () => (await connect(6380, {})).get('a'));
await out('flushdb', () => r.flushdb());
await sendAll(words => r.call(...words));
process.exit(0);
