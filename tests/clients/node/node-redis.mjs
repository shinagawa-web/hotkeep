import {createClient} from 'redis';
import {PASSWORD, out, sendAll} from './common.mjs';

const connect = async (port, options) => {
  const client = createClient({socket: {host: '127.0.0.1', port, reconnectStrategy: false}, ...options});
  client.on('error', () => {});
  await client.connect();
  return client;
};
const r = await connect(6379, {});

await out('set ex nx', async () => [await r.set('m1', 'v', {EX:100, NX:true}), await r.set('m1', 'w', {NX:true}), await r.get('m1')]);
await out('mset mget', async () => [await r.mSet({m2:'1', m3:'2'}), await r.mGet(['m2', 'm3', 'zz'])]);
await out('incrbyfloat', () => r.incrByFloat('n1', 1.5));
await out('getrange', () => r.getRange('m1', 0, 0));
await out('hset hgetall', async () => [await r.hSet('m5', {a:1, b:2}), await r.hGetAll('m5')]);
await out('rpush lrange', async () => [await r.rPush('m6', ['a', 'b']), await r.lRange('m6', 0, -1)]);
await out('lrem', () => r.lRem('m6', 1, 'a'));
await out('sadd smembers', async () => [await r.sAdd('m7', ['a', 'b']), (await r.sMembers('m7')).sort()]);
await out('sinter', async () => (await r.sInter(['m7', 'm7'])).sort());
await out('zadd zrange withscores', async () => [await r.zAdd('m8', [{score:1, value:'a'}, {score:2, value:'b'}]), await r.zRangeWithScores('m8', 0, -1)]);
await out('zrange desc', () => r.zRange('m8', 0, -1, {REV:true}));
await out('scan iterate', async () => {const found=[];for await(const keys of r.scanIterator({MATCH:'m?', COUNT:1000}))found.push(...keys);return found.sort()});
await out('hscan iterate', async () => {const found=[];for await(const fields of r.hScanIterator('m5'))found.push(...fields.map(({field, value})=>field+value));return found.sort()});
await out('pipeline', () => r.multi().set('m9', '1').incr('m9').execAsPipeline());
await out('transaction', () => r.multi().set('m9', '1').incr('m9').exec());
await out('watch conflict', async () => {await r.watch('m9');const o=await connect(6379, {});await o.set('m9', '5');const x=await r.multi().incr('m9').exec();return x});
await out('expireat ttl', async () => [await r.expireAt('m1', 4000000000), await r.ttl('m1')>1000]);
await out('rename', () => r.rename('m2', 'm2b'));
await out('connect db 1', async () => {const o=await connect(6379, {database:1});return[await o.set('d1', 'x'), await r.get('d1')]});
await out('connect password', async () => (await connect(6380, {password:PASSWORD})).set('a', 'b'));
await out('connect password db name', async () => (await connect(6380, {password:PASSWORD, database:2, name:'n'})).set('a', 'b'));
await out('connect no password', async () => (await connect(6380, {})).get('a'));
await out('flushdb', () => r.flushDb());
await sendAll(words => r.sendCommand(words));
process.exit(0);
