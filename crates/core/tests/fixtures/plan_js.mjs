// Records what the browser version does, so the Rust port can be compared with it.
// node plan_js.mjs <plan.js> <test.jsonl> > plan_js.json
import fs from 'node:fs';
const [, , planPath, testPath] = process.argv;
// The 30 second reverse limit was a browser memory limit. The desktop version doesn't have it.
const source = fs.readFileSync(planPath, 'utf8').replace(/^.*Reverse works up to.*$/m, '');
const { plan, segments } = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));
const requests = fs.readFileSync(testPath, 'utf8').trim().split('\n').map((l) => JSON.parse(l).calls.filter((c) => c.name !== 'unsupported')).filter((c) => c.length);
const videos = [[1920, 1080, 240, true], [1080, 1920, 240, true], [720, 576, 17.5, false], [853, 481, 61.25, true]];
const out = [];
for (const [width, height, duration, audio] of videos) for (const calls of requests) {
  const video = { width, height, duration, audio };
  const edits = calls.map(({ name, args }) => ({ action: name, ...args }));
  try {
    const p = plan(calls, video);
    const graph = p.args[p.args.indexOf('-filter_complex') + 1];
    const size = [...graph.matchAll(/(?:scale|pad)=(\d+):(\d+)/g)].at(-1);
    const rate = p.args.indexOf('-b:v');
    out.push({ video, edits, segments: segments(calls, duration), length: p.length,
      size: p.format === 'mp3' ? null : [+size[1], +size[2]], kbps: rate < 0 ? null : parseInt(p.args[rate + 1]) });
  } catch (e) { out.push({ video, edits, error: e.message }); }
}
console.log('[\n' + out.map((o) => JSON.stringify(o)).join(',\n') + '\n]');
