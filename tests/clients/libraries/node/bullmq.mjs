// Uses job queues of BullMQ. With the argument "hang" it takes one job and never ends it.
import {fork} from 'node:child_process';
import {FlowProducer, Queue, QueueEvents, Worker} from 'bullmq';
import {check, expect, numbers, sleep, until} from './common.mjs';

const connection = {host: '127.0.0.1', port: 6379, maxRetriesPerRequest: null};
const opened = [];

function open(kind, name, ...rest) {
  const last = typeof rest.at(-1) === 'object' ? rest.pop() : {};
  const one = new kind(name, ...rest, {connection, ...last});
  one.on('error', () => {});
  opened.push(one);
  return one;
}

if (process.argv[2] === 'hang') {
  open(Worker, 'stalled', async () => {
    process.send('taken');
    await sleep(1000000);
  }, {lockDuration: 1000, stalledInterval: 500});
  await sleep(1000000);
}

await check('many jobs', async () => {
  const queue = open(Queue, 'many');
  const done = [];
  open(Worker, 'many', async job => done.push(job.data.number), {concurrency: 20});
  open(Worker, 'many', async job => done.push(job.data.number), {concurrency: 20});
  await queue.addBulk(numbers(1000).map(number => ({name: 'job', data: {number}})));
  await until(async () => expect(await queue.getCompletedCount(), 1000));
  expect(done.sort((a, b) => a - b), numbers(1000));
});
await check('priorities', async () => {
  const queue = open(Queue, 'priorities');
  const done = [];
  await queue.pause();
  for (const priority of [3, 1, 2, 1]) await queue.add('job', {priority}, {priority});
  open(Worker, 'priorities', async job => done.push(job.data.priority));
  await sleep(300);
  expect(done, []);
  await queue.resume();
  await until(() => expect(done, [1, 1, 2, 3]));
});
await check('delayed jobs', async () => {
  const queue = open(Queue, 'delayed');
  const done = [];
  open(Worker, 'delayed', async job => done.push([job.data, Date.now() - job.timestamp >= job.data]));
  for (const delay of [900, 300, 600]) await queue.add('job', delay, {delay});
  expect(await queue.getDelayedCount(), 3);
  await until(() => expect(done, [[300, true], [600, true], [900, true]]));
});
await check('jobs that fail are tried again', async () => {
  const queue = open(Queue, 'failing');
  open(Worker, 'failing', async job => {
    if (job.attemptsMade < job.data) throw new Error('not yet');
    return 'done';
  });
  const options = {attempts: 3, backoff: {type: 'exponential', delay: 50}};
  const [first, second] = [await queue.add('job', 2, options), await queue.add('job', 3, options)];
  await until(async () => expect([await first.getState(), await second.getState()], ['completed', 'failed']));
  expect((await queue.getJob(second.id)).failedReason, 'not yet');
  await (await queue.getJob(second.id)).retry();
  await until(async () => expect(await second.getState(), 'completed'));
});
await check('a parent waits for its children', async () => {
  open(Worker, 'children', async job => job.data * 2);
  open(Worker, 'parents', async job => Object.values(await job.getChildrenValues()).reduce((a, b) => a + b, 0));
  const flow = new FlowProducer({connection});
  opened.push(flow);
  const children = numbers(20).map(data => ({name: 'child', queueName: 'children', data}));
  const {job} = await flow.add({name: 'parent', queueName: 'parents', children});
  const events = open(QueueEvents, 'parents');
  expect(await job.waitUntilFinished(events, 20000), 380);
});
await check('limited rate', async () => {
  const queue = open(Queue, 'limited');
  const times = [];
  open(Worker, 'limited', async () => times.push(Date.now()), {concurrency: 10, limiter: {max: 5, duration: 500}});
  await queue.addBulk(numbers(15).map(data => ({name: 'job', data})));
  await until(() => expect(times.length, 15));
  if (times.at(-1) - times[0] < 900) throw new Error(`15 jobs took ${times.at(-1) - times[0]} ms`);
});
await check('repeated jobs', async () => {
  const queue = open(Queue, 'repeated');
  let count = 0;
  open(Worker, 'repeated', async () => count++);
  await queue.upsertJobScheduler('tick', {every: 200}, {name: 'tick'});
  await until(() => { if (count < 4) throw new Error(`${count} runs`); });
  expect(await queue.removeJobScheduler('tick'), true);
  await sleep(300);
  const before = count;
  await sleep(700);
  expect(count, before);
});
await check('the same job is added once', async () => {
  const queue = open(Queue, 'once');
  const deduplication = {id: 'one', ttl: 700};
  const add = () => queue.add('job', 1, {deduplication});
  expect((await add()).id, (await add()).id);
  expect(await queue.getWaitingCount(), 1);
  await sleep(900);
  await add();
  expect(await queue.getWaitingCount(), 2);
});
await check('the job of a killed worker is done by another', async () => {
  const queue = open(Queue, 'stalled');
  const child = fork('./bullmq.mjs', ['hang']);
  const taken = new Promise(done => child.once('message', done));
  await queue.add('job', 1);
  await taken;
  child.kill('SIGKILL');
  const done = [];
  open(Worker, 'stalled', async job => done.push(job.data), {lockDuration: 1000, stalledInterval: 500});
  await until(() => expect(done, [1]));
});
await check('a queue is removed', async () => {
  const queue = open(Queue, 'many');
  await queue.obliterate({force: true});
  expect(await queue.getJobCounts('completed', 'waiting', 'active'), {completed: 0, waiting: 0, active: 0});
});
await Promise.race([Promise.all(opened.map(one => one.close())), sleep(5000)]).catch(() => {});
await check('done', async () => {});
process.exit(0);
