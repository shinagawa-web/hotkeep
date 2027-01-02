// Uses the cache inside of node-redis, which the server tells about changes.
import {BasicClientSideCache, createClient} from 'redis';
import {check, expect, numbers, sleep, until} from './common.mjs';

const clientSideCache = new BasicClientSideCache({ttl: 0, maxEntries: 0, evictPolicy: 'LRU'});
const cached = await createClient({RESP: 3, clientSideCache}).connect();
const other = await createClient().connect();

async function reads() {
  const info = await other.info('stats');
  const count = name => Number(info.match(new RegExp(`${name}:(\\d+)`))[1]);
  return count('keyspace_hits') + count('keyspace_misses');
}
const sees = (key, expected) => until(async () => expect(await cached.get(key), expected));

await check('values are kept in the client', async () => {
  await other.set('kept', 'one');
  expect(await cached.get('kept'), 'one');
  const before = await reads();
  for (const _ of numbers(100)) expect(await cached.get('kept'), 'one');
  expect(await reads() - before, 0);
});
await check('changes of others are seen', async () => {
  await other.set('changed', '0');
  for (const number of numbers(50)) {
    await sees('changed', String(number));
    await other.incr('changed');
  }
  await other.del('changed');
  await sees('changed', null);
});
await check('many changes at once are seen', async () => {
  const keys = numbers(200).map(number => `many:${number}`);
  await Promise.all(keys.map(key => other.set(key, 'old')));
  await Promise.all(keys.map(key => cached.get(key)));
  await Promise.all(keys.flatMap(key => [other.set(key, 'new'), cached.get(key)]));
  await Promise.all(keys.map(key => sees(key, 'new')));
});
await check('ended keys are seen', async () => {
  await other.set('short', 'one', {PX: 300});
  expect(await cached.get('short'), 'one');
  await sleep(500);
  await sees('short', null);
});
await check('FLUSHALL is seen', async () => {
  await other.set('flushed', 'one');
  expect(await cached.get('flushed'), 'one');
  await other.flushAll();
  await sees('flushed', null);
});
await check('done', async () => {});
process.exit();
