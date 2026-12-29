export const sleep = time => new Promise(done => setTimeout(done, time));
export const numbers = count => Array.from({length: count}, (_, number) => number);

export async function check(name, call) {
  const late = sleep(20000).then(() => { throw new Error('not done after 20 seconds'); });
  const result = await Promise.race([call(), late]).then(() => 'ok', error => `${error.name}: ${error.message}`);
  console.log(`${name}\t${result.replaceAll('\n', '~')}`);
}

export function expect(actual, expected) {
  const [found, wanted] = [actual, expected].map(value => JSON.stringify(value));
  if (found !== wanted) throw new Error(`${found} instead of ${wanted}`);
}

export async function until(call, seconds = 10) {
  const end = Date.now() + seconds * 1000;
  for (;;) {
    try {
      return await call();
    } catch (error) {
      if (Date.now() > end) throw error;
      await sleep(50);
    }
  }
}
