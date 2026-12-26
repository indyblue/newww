// Runs named tests one after another; the process fails if one does.
const queue = [];
module.exports = (name, fn) => {
  queue.push([name, fn]);
  if (queue.length > 1) return;
  setImmediate(async () => {
    let failed = 0;
    for (const [name, fn] of queue) {
      let timer;
      try {
        await Promise.race([
          (async () => fn())(),
          new Promise((_, reject) => { timer = setTimeout(() => reject(new Error('test timed out')), 8000); }),
        ]);
      } catch (e) { failed++; console.error(`FAIL ${name}:`, e); }
      clearTimeout(timer);
    }
    if (failed) process.exit(1);
  });
};
