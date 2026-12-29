// Uses sessions of connect-redis, locks of Redlock and limits of rate-limiter-flexible.
import {createServer} from 'node:http';
import {RedisStore} from 'connect-redis';
import session from 'express-session';
import Redis from 'ioredis';
import limits from 'rate-limiter-flexible';
import {createClient} from 'redis';
import Redlock from 'redlock';
import {check, expect, numbers, sleep, until} from './common.mjs';

const client = await createClient().connect();
const other = new Redis();
const store = new RedisStore({client, prefix: 'session:'});

const use = session({store, secret: 'secret', resave: false, saveUninitialized: false, rolling: true, cookie: {maxAge: 1500}});
const server = createServer((request, response) => use(request, response, error => {
  if (error) return response.writeHead(500).end(error.message);
  if (request.url === '/end') return request.session.destroy(() => response.end('ended'));
  request.session.count = (request.session.count ?? 0) + 1;
  response.end(String(request.session.count));
}));
await new Promise(done => server.listen(8080, '127.0.0.1', done));

async function visit(cookie, path = '/') {
  const response = await fetch(`http://127.0.0.1:8080${path}`, {headers: cookie ? {cookie} : {}});
  return [await response.text(), response.headers.get('set-cookie')?.split(';')[0] ?? cookie];
}

await check('connect-redis: sessions of many users', async () => {
  const counts = await Promise.all(numbers(50).map(async () => {
    let [count, cookie] = await visit();
    for (const _ of numbers(4)) [count, cookie] = await visit(cookie);
    return count;
  }));
  expect(counts, numbers(50).map(() => '5'));
  expect(await store.length(), 50);
  expect((await store.all()).map(({count}) => count), numbers(50).map(() => 5));
});
await check('connect-redis: used sessions stay, others expire', async () => {
  const [, used] = await visit();
  const [, unused] = await visit();
  for (const _ of numbers(4)) {
    await sleep(600);
    await visit(used);
  }
  expect([(await visit(used))[0], (await visit(unused))[0]], ['6', '1']);
});
await check('connect-redis: sessions are ended', async () => {
  const [, cookie] = await visit();
  expect((await visit(cookie, '/end'))[0], 'ended');
  expect((await visit(cookie))[0], '1');
  await store.clear();
  expect(await store.length(), 0);
});

const redlock = new Redlock([other], {retryCount: -1, retryDelay: 20, retryJitter: 20});
await check('Redlock: one at a time', async () => {
  let inside = 0;
  let most = 0;
  let count = 0;
  await Promise.all(numbers(20).map(() => redlock.using(['lock:a', 'lock:b'], 2000, async () => {
    most = Math.max(most, ++inside);
    const before = count;
    await sleep(20);
    count = before + 1;
    inside--;
  })));
  expect([most, count], [1, 20]);
});
await check('Redlock: locks are extended and expire', async () => {
  const once = new Redlock([other], {retryCount: 0});
  const isTaken = () => once.acquire(['lock:c'], 300).then(() => false, () => true);
  const lock = await once.acquire(['lock:c'], 300);
  await sleep(200);
  const longer = await lock.extend(600);
  await sleep(300);
  expect(await isTaken(), true);
  await sleep(500);
  expect(await isTaken(), false);
  expect(await longer.release().then(() => 'released', () => 'lost'), 'lost');
});

const {RateLimiterRedis, RateLimiterQueue} = limits;
for (const [name, options] of [['ioredis', {storeClient: other}], ['node-redis', {storeClient: client, useRedisPackage: true}]]) {
  await check(`rate-limiter-flexible with ${name}`, async () => {
    const limiter = new RateLimiterRedis({...options, keyPrefix: name, points: 5, duration: 1, blockDuration: 2});
    const results = await Promise.allSettled(numbers(9).map(() => limiter.consume('user')));
    expect(results.filter(({status}) => status === 'fulfilled').length, 5);
    const {reason} = results.find(({status}) => status === 'rejected');
    if (!(reason.msBeforeNext > 1000 && reason.msBeforeNext <= 2000)) throw reason instanceof Error ? reason : new Error(`${reason.msBeforeNext} ms`);
    await sleep(2200);
    expect((await limiter.consume('user')).remainingPoints, 4);
    await limiter.delete('user');
    expect(await limiter.get('user'), null);
  });
}
await check('rate-limiter-flexible: waiting for a turn', async () => {
  const limiter = new RateLimiterRedis({storeClient: other, keyPrefix: 'queue', points: 5, duration: 1});
  const queue = new RateLimiterQueue(limiter);
  const start = Date.now();
  await Promise.all(numbers(12).map(() => queue.removeTokens(1)));
  if (Date.now() - start < 1000) throw new Error(`12 turns took ${Date.now() - start} ms`);
});
await until(() => {});
await check('done', async () => {});
process.exit(0);
