import fs from 'node:fs';

export const PASSWORD = process.argv[2];

const limited = promise => Promise.race([
  promise,
  new Promise((_, reject) => setTimeout(() => reject(new Error('no reply in 4 seconds')), 4000)),
]);

const plain = (key, value) => {
  if (value instanceof Error) return 'ERR: ' + value.message;
  if (value instanceof Map || value instanceof Set) return [...value];
  return typeof value === 'bigint' ? String(value) : value;
};

export async function out(name, call) {
  let text;
  try {
    text = String(JSON.stringify(await limited(Promise.resolve().then(call)), plain));
  } catch (error) {
    text = 'ERR: ' + error.message;
  }
  console.log(name + '\t' + text.replaceAll('\n', '~'));
}

export async function sendAll(send) {
  for (const line of fs.readFileSync('/clients/commands.txt', 'utf8').trim().split('\n')) {
    const [name, command] = line.split('\t');
    await out(name, () => send(command.split(' ')));
  }
}

process.on('unhandledRejection', () => {});
