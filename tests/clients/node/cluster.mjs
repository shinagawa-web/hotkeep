// Uses a cluster while slots move and servers change or stop, and a server that starts again.
import Redis from 'ioredis';

const PORTS = [7001, 7002, 7003, 7004, 7005, 7006];
const sleep = time => new Promise(done => setTimeout(done, time));
const numbers = count => Array.from({length: count}, (_, number) => number);

async function check(name, call) {
  let result = 'ok';
  try {
    await call();
  } catch (error) {
    result = `${error.name}: ${error.message}`.replaceAll('\n', '~');
  }
  console.log(`${name}\t${result}`);
}

function expect(actual, expected) {
  const [found, wanted] = [actual, expected].map(value => JSON.stringify(value));
  if (found !== wanted) throw new Error(`${found} instead of ${wanted}`);
}

async function until(call, seconds = 30) {
  const end = Date.now() + seconds * 1000;
  for (;;) {
    try {
      return await call();
    } catch (error) {
      if (Date.now() > end) throw error;
      await sleep(100);
    }
  }
}

async function ask(port, ...words) {
  const client = new Redis({host: '127.0.0.1', port, retryStrategy: null, maxRetriesPerRequest: 0, commandTimeout: 10000});
  client.on('error', () => {});
  try {
    return await client.call(...words);
  } finally {
    client.disconnect();
  }
}

const shutDown = port => ask(port, 'SHUTDOWN', 'NOSAVE').catch(() => {});

// The primary of a slot, one of its replicas and another primary.
async function findServers(slot, asked) {
  let text;
  for (const port of asked ? [asked] : PORTS) {
    text = await ask(port, 'CLUSTER', 'NODES').catch(() => undefined);
    if (text) break;
  }
  const servers = text.trim().split('\n').map(line => line.split(' ')).filter(words => !words[2].includes('fail')).map(words => ({
    id: words[0],
    port: Number(words[1].split('@')[0].split(':')[1]),
    primary: words[3],
    ranges: words.slice(8).filter(word => !word.startsWith('[')).map(word => word.split('-').map(Number)),
  }));
  const owner = servers.find(({ranges}) => ranges.some(range => range[0] <= slot && slot <= range.at(-1)));
  const replica = servers.find(({primary}) => primary === owner?.id);
  const other = servers.find(server => server.ranges.length && server !== owner);
  return {owner, replica, other};
}

async function underLoad(client, key, disturb) {
  let acknowledged = 0;
  let stopped = false;
  const work = (async () => {
    while (!stopped) {
      await client.incr(key).then(() => acknowledged++, () => sleep(10));
    }
  })();
  const expectMore = than => {
    if (acknowledged <= than) throw new Error(`no write succeeds, ${acknowledged} did before`);
  };
  try {
    await until(() => expectMore(100));
    await disturb();
    const before = acknowledged;
    await until(() => expectMore(before + 100));
  } finally {
    stopped = true;
    await work;
  }
  const value = Number(await until(() => client.get(key)));
  if (value < acknowledged) throw new Error(`${acknowledged} writes were acknowledged, ${value} are left`);
}

const connect = options => {
  const client = new Redis.Cluster([{host: '127.0.0.1', port: 7001}], options);
  client.on('error', () => {});
  return client;
};
const cluster = connect({});

await check('keys on all servers', async () => {
  await Promise.all(numbers(300).map(number => cluster.set(`key:${number}`, number)));
  expect(await Promise.all(numbers(300).map(number => cluster.get(`key:${number}`))), numbers(300).map(String));
});
await check('pipeline', async () => {
  const pipeline = cluster.pipeline();
  numbers(100).forEach(() => pipeline.incr('{p}:count'));
  expect(await pipeline.exec(), numbers(100).map(number => [null, number + 1]));
});
await check('transaction', async () => {
  expect(await cluster.multi().set('{t}:a', 1).incr('{t}:a').exec(), [[null, 'OK'], [null, 2]]);
});
await check('reads from replicas', async () => {
  if (!(await findServers(0)).replica) throw new Error('there is no replica');
  const reader = connect({scaleReads: 'slave'});
  for (const number of numbers(300)) {
    await until(async () => expect(await reader.get(`key:${number}`), String(number)), 5);
  }
  reader.disconnect();
});
await check('writes while a slot moves', async () => {
  await Promise.all(numbers(200).map(number => cluster.set(`{m}:${number}`, number)));
  const slot = await ask(7001, 'CLUSTER', 'KEYSLOT', '{m}');
  const {owner: source, other: target} = await findServers(slot);
  await underLoad(cluster, '{m}:count', async () => {
    await ask(target.port, 'CLUSTER', 'SETSLOT', slot, 'IMPORTING', source.id);
    await ask(source.port, 'CLUSTER', 'SETSLOT', slot, 'MIGRATING', target.id);
    for (;;) {
      const keys = await ask(source.port, 'CLUSTER', 'GETKEYSINSLOT', slot, 10);
      if (!keys.length) break;
      await ask(source.port, 'MIGRATE', '127.0.0.1', target.port, '', 0, 5000, 'KEYS', ...keys);
    }
    await ask(target.port, 'CLUSTER', 'SETSLOT', slot, 'NODE', target.id);
    await ask(source.port, 'CLUSTER', 'SETSLOT', slot, 'NODE', target.id);
  });
  expect((await findServers(slot, target.port)).owner.port, target.port);
  for (const number of numbers(200)) {
    expect(await until(() => cluster.get(`{m}:${number}`)), String(number));
  }
});
await check('writes during a failover', async () => {
  const slot = await ask(7001, 'CLUSTER', 'KEYSLOT', '{f}');
  const {port} = (await findServers(slot)).replica;
  await underLoad(cluster, '{f}:count', async () => {
    expect(await ask(port, 'CLUSTER', 'FAILOVER'), 'OK');
    await until(async () => expect((await findServers(slot, port)).owner.port, port));
  });
});
await check('a primary is lost', async () => {
  const slot = await ask(7001, 'CLUSTER', 'KEYSLOT', '{k}');
  const {owner, replica} = await findServers(slot);
  await Promise.all(numbers(50).map(number => cluster.set(`{k}:${number}`, number)));
  await until(async () => expect(await ask(replica.port, 'DBSIZE'), await ask(owner.port, 'DBSIZE')));
  await shutDown(owner.port);
  await until(() => cluster.set('{k}:after', 1));
  for (const number of numbers(50)) {
    expect(await until(() => cluster.get(`{k}:${number}`)), String(number));
  }
});
await check('the server starts again', async () => {
  const [client, subscriber] = [0, 1].map(() => new Redis());
  const messages = [];
  for (const one of [client, subscriber]) one.on('error', () => {});
  subscriber.on('message', (_, text) => messages.push(text));
  await subscriber.subscribe('news');
  await client.set('before', 1);
  await shutDown(6379);
  await until(() => client.set('after', 2));
  expect(await client.mget('before', 'after'), [null, '2']);
  await until(async () => {
    await client.publish('news', 'hello');
    expect(messages[0], 'hello');
  });
});
await check('done', () => {});
process.exit(0);
