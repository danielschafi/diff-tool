import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { promisify } from 'node:util';
import {
  BUDGETS,
  EXPECTED_FIRST_FILE,
  EXPECTED_FIRST_LINE,
  PROTOCOL_SCHEMA,
  REAL_APP_MODE,
  invokeNativeProbe,
  parseTrace,
  percentile,
  redactUrl,
  validateAndAggregate,
  validateLoopbackUrl,
} from './native-measure.mjs';

const exec = promisify(execFile);
const cli = join(import.meta.dirname, 'native-measure.mjs');
const MiB = 1024 * 1024;
const cleanup = (t, dir) => t.after(() => rm(dir, { recursive: true, force: true }));

function makeSession(overrides = {}) {
  return {
    schema: PROTOCOL_SCHEMA,
    type: 'session',
    appMode: REAL_APP_MODE,
    fixtureSize: 'large',
    displayRefreshHz: 60,
    displayScale: 2,
    ...overrides,
  };
}

function makeLaunch(run, overrides = {}) {
  return {
    schema: PROTOCOL_SCHEMA,
    type: 'launch',
    run,
    windowVisible: true,
    windowActive: true,
    firstFile: EXPECTED_FIRST_FILE,
    firstLine: EXPECTED_FIRST_LINE,
    serviceMs: 40 + (run % 5),
    transferMs: 8 + (run % 3),
    decodeMs: 12 + (run % 4),
    firstReadablePaintMs: 180 + run * 2,
    responseBytes: 512_000 + run * 100,
    nativeRssBytes: 110 * MiB,
    serviceRssBytes: 64 * MiB,
    ...overrides,
  };
}

function makeJump(index, overrides = {}) {
  return {
    schema: PROTOCOL_SCHEMA,
    type: 'jump',
    index,
    windowVisible: true,
    windowActive: true,
    painted: true,
    inputToPaintMs: 12 + (index % 10),
    ...overrides,
  };
}

function makeScroll(overrides = {}) {
  return {
    schema: PROTOCOL_SCHEMA,
    type: 'scroll',
    windowVisible: true,
    windowActive: true,
    hiddenFrames: 0,
    inactiveFrames: 0,
    displayRefreshHz: 60,
    durationMs: 30_000,
    frameIntervalsMs: Array.from({ length: 1800 }, (_, i) => (i % 10 === 0 ? 16.5 : 16.2)),
    ...overrides,
  };
}

function makeReload(index, overrides = {}) {
  return {
    schema: PROTOCOL_SCHEMA,
    type: 'reload',
    index,
    windowVisible: true,
    windowActive: true,
    serviceMs: 35,
    transferMs: 7,
    decodeMs: 11,
    firstReadablePaintMs: 150,
    responseBytes: 512_000,
    nativeRssBytes: 120 * MiB + (index % 2) * MiB,
    serviceRssBytes: 66 * MiB,
    ...overrides,
  };
}

function toNdjson(events) {
  return events.map(e => JSON.stringify(e)).join('\n') + '\n';
}

test('aggregates full small-fixture launch trace with separated stages and nearest-rank p95', () => {
  const launches = Array.from({ length: 20 }, (_, i) => makeLaunch(i));
  const events = [makeSession({ fixtureSize: 'small' }), ...launches];
  const report = validateAndAggregate(events, { minLaunches: 20 });

  assert.equal(report.schema, PROTOCOL_SCHEMA);
  assert.equal(report.session.appMode, REAL_APP_MODE);
  assert.equal(report.session.fixtureSize, 'small');
  assert.equal(report.service.launchMs.count, 20);
  assert.equal(report.transfer.launchMs.count, 20);
  assert.equal(report.transfer.responseBytes.count, 20);
  assert.equal(report.decode.launchMs.count, 20);
  // Runs 0..19 -> 180..218 step 2. Nearest-rank p95 = index ceil(20 * 0.95) - 1 = 18 -> 216.
  assert.equal(report.firstReadablePaint.launchMs.p95, 216);
  assert.equal(report.firstReadablePaint.launchMs.p95, percentile(launches.map(l => l.firstReadablePaintMs), 0.95));
  assert.equal(report.inputToPaint, null);
  assert.equal(report.frames, null);
  assert.equal(report.memory.nativePeakRssBytes, 110 * MiB);
  assert.equal(report.memory.servicePeakRssBytes, 64 * MiB);
  assert.equal(report.budgets.firstReadablePaint, true);
  assert.equal(report.budgets.inputToPaint, null);
  assert.equal(report.budgets.scrollP95, null);
  assert.equal(report.budgets.scrollMaxStall, null);
  assert.equal(report.budgets.nativePeakRss, true);
  assert.equal(report.budgets.noSustainedGrowth, null);
  assert.equal(report.budgets.allPassed, true);
});

test('aggregates full large-fixture trace across launch, 200 jumps, 30s 60 Hz scroll and 10 reloads', () => {
  const events = [
    makeSession({ fixtureSize: 'large' }),
    makeLaunch(0),
    ...Array.from({ length: 200 }, (_, i) => makeJump(i)),
    makeScroll(),
    ...Array.from({ length: 10 }, (_, i) => makeReload(i)),
  ];
  const report = validateAndAggregate(events, {
    minLaunches: 1,
    minJumps: 200,
    minScrollDurationMs: 30_000,
    minReloads: 10,
  });

  assert.equal(report.service.reloadMs.count, 10);
  assert.equal(report.transfer.responseBytes.count, 11);
  assert.equal(report.decode.reloadMs.count, 10);
  assert.equal(report.firstReadablePaint.reloadMs.count, 10);
  assert.equal(report.inputToPaint.jumpMs.count, 200);
  assert.equal(report.inputToPaint.jumpMs.p95, 21);
  assert.equal(report.frames.count, 1800);
  assert.equal(report.frames.durationMs, 30_000);
  assert.equal(report.frames.intervalsMs.p95, 16.5);
  assert.equal(report.frames.stallsOver100Ms, 0);
  assert.equal(report.frames.hiddenFrames, 0);
  assert.equal(report.frames.inactiveFrames, 0);
  assert.equal(report.memory.nativePeakRssBytes, 121 * MiB);
  assert.equal(report.memory.servicePeakRssBytes, 66 * MiB);
  assert.equal(report.memory.sustainedGrowth, false);
  assert.equal(report.budgets.allPassed, true);
});

test('flags each over-budget metric independently', () => {
  const baseEvents = () => [
    makeSession({ fixtureSize: 'large' }),
    makeLaunch(0),
    ...Array.from({ length: 20 }, (_, i) => makeJump(i)),
    makeScroll({ frameIntervalsMs: Array.from({ length: 60 }, () => 16.0), durationMs: 1000 }),
    ...Array.from({ length: 10 }, (_, i) => makeReload(i)),
  ];

  // Slow first readable paint
  let events = baseEvents();
  events[1].firstReadablePaintMs = BUDGETS.firstReadablePaintP95Ms + 1;
  let report = validateAndAggregate(events);
  assert.equal(report.budgets.firstReadablePaint, false);
  assert.equal(report.budgets.allPassed, false);

  // Slow input-to-paint jump
  events = baseEvents();
  events[2].inputToPaintMs = BUDGETS.inputToPaintP95Ms + 1;
  events[3].inputToPaintMs = BUDGETS.inputToPaintP95Ms + 5;
  report = validateAndAggregate(events);
  assert.equal(report.budgets.inputToPaint, false);
  assert.equal(report.budgets.allPassed, false);

  // Slow scroll p95
  events = baseEvents();
  const scrollEvent = events.find(e => e.type === 'scroll');
  scrollEvent.frameIntervalsMs = Array.from({ length: 60 }, () => 18.0);
  report = validateAndAggregate(events);
  assert.equal(report.budgets.scrollP95, false);
  assert.equal(report.budgets.scrollMaxStall, true);
  assert.equal(report.budgets.allPassed, false);

  // Stall over 100 ms
  events = baseEvents();
  events.find(e => e.type === 'scroll').frameIntervalsMs[0] = 105.0;
  report = validateAndAggregate(events);
  assert.equal(report.frames.stallsOver100Ms, 1);
  assert.equal(report.budgets.scrollMaxStall, false);
  assert.equal(report.budgets.allPassed, false);

  // Native peak RSS over 300 MiB
  events = baseEvents();
  events[1].nativeRssBytes = BUDGETS.nativePeakRssBytes + 1;
  report = validateAndAggregate(events);
  assert.equal(report.budgets.nativePeakRss, false);
  assert.equal(report.budgets.allPassed, false);

  // Sustained RSS growth across reloads
  events = baseEvents();
  events
    .filter(e => e.type === 'reload')
    .forEach((e, i) => {
      e.nativeRssBytes = (120 + i * 4) * MiB;
    });
  report = validateAndAggregate(events);
  assert.equal(report.memory.sustainedGrowth, true);
  assert.equal(report.budgets.noSustainedGrowth, false);
  assert.equal(report.budgets.allPassed, false);
});

test('rejects hidden and inactive windows across every event type', () => {
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0, { windowVisible: false })]),
    /windowVisible/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0, { windowActive: false })]),
    /windowActive/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0), makeJump(0, { windowVisible: false })]),
    /windowVisible/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0), makeJump(0, { windowActive: false })]),
    /windowActive/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0), makeScroll({ hiddenFrames: 1 })]),
    /hiddenFrames/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0), makeScroll({ inactiveFrames: 3 })]),
    /inactiveFrames/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0), makeReload(0, { windowVisible: false })]),
    /windowVisible/,
  );
});

test('rejects wrong or mismatched display refresh rates and accepts 59.94 Hz', () => {
  for (const hz of [120, 30, 0, -60, Number.NaN]) {
    assert.throws(
      () => validateAndAggregate([makeSession({ displayRefreshHz: hz }), makeLaunch(0)]),
      /displayRefreshHz|refresh rate/,
    );
  }
  assert.throws(
    () => validateAndAggregate([makeSession({ displayRefreshHz: 60 }), makeLaunch(0), makeScroll({ displayRefreshHz: 120 })]),
    /refresh rate/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession({ displayRefreshHz: 59 }), makeLaunch(0), makeScroll({ displayRefreshHz: 61.5 })]),
    /Mismatched/,
  );
  const report = validateAndAggregate([
    makeSession({ displayRefreshHz: 59.94 }),
    makeLaunch(0),
    makeScroll({ displayRefreshHz: 59.94 }),
  ]);
  assert.equal(report.session.displayRefreshHz, 59.94);
  assert.equal(report.frames.displayRefreshHz, 59.94);
});

test('rejects missing samples and duplicate indexes', () => {
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0)], { minLaunches: 2 }),
    /Insufficient launch samples/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0), makeJump(0)], { minJumps: 200 }),
    /Insufficient jump samples/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0)], { minScrollDurationMs: 30_000 }),
    /Missing scroll trace/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0), makeScroll({ durationMs: 5000 })], { minScrollDurationMs: 30_000 }),
    /Insufficient scroll duration/,
  );
  assert.throws(
    () => validateAndAggregate(
      [makeSession(), makeLaunch(0), makeScroll({ durationMs: 30_000, frameIntervalsMs: [16.6] })],
      { minScrollDurationMs: 30_000 },
    ),
    /Insufficient scroll frames/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0), makeScroll({ frameIntervalsMs: [] })]),
    /non-empty array/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0), makeReload(0)], { minReloads: 10 }),
    /Insufficient reload samples/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0), makeLaunch(0)]),
    /Duplicate launch run index/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0), makeJump(0), makeJump(0)]),
    /Duplicate jump index/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0), makeReload(0), makeReload(0)]),
    /Duplicate reload index/,
  );
});

test('rejects synthetic scroll probe and malformed or invalid traces', () => {
  for (const mode of ['synthetic_benchmark', 'benchmark', 'synthetic', 'probe', '']) {
    assert.throws(
      () => validateAndAggregate([makeSession({ appMode: mode }), makeLaunch(0)]),
      /synthetic|appMode/,
    );
  }
  assert.throws(() => parseTrace(''), /empty/);
  assert.throws(() => parseTrace('{not json'), /Invalid JSON on trace line 1/);
  assert.throws(
    () => parseTrace(JSON.stringify({ schema: 'wrong.v0', type: 'session' })),
    /Invalid schema/,
  );
  assert.throws(
    () => parseTrace(JSON.stringify({ schema: PROTOCOL_SCHEMA, type: 'bogus' })),
    /Unknown event type/,
  );
  assert.throws(
    () => validateAndAggregate([makeLaunch(0)]),
    /First trace event must be a session header/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0, { serviceMs: -1 })]),
    /serviceMs/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0, { decodeMs: Number.NaN })]),
    /decodeMs/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0, { firstFile: 'other.ts' })]),
    /firstFile mismatch/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0, { firstLine: '// wrong' })]),
    /firstLine mismatch/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0), makeJump(0, { painted: false })]),
    /painted must be true/,
  );
  assert.throws(
    () => validateAndAggregate([makeSession(), makeLaunch(0), makeReload(0, { serviceRssBytes: undefined })]),
    /serviceRssBytes/,
  );
});

test('enforces private loopback link handoff and rejects secret leakage in traces', async t => {
  assert.equal(redactUrl('http://127.0.0.1:4321/?token=abc123#review=deadbeef'), 'http://127.0.0.1:4321');
  assert.throws(() => validateLoopbackUrl('https://127.0.0.1:4321/'), /http:/);
  assert.throws(() => validateLoopbackUrl('http://localhost:4321/'), /127\.0\.0\.1/);
  assert.throws(() => validateLoopbackUrl('http://example.com:4321/'), /127\.0\.0\.1/);
  assert.throws(() => validateLoopbackUrl('http://127.0.0.1/'), /explicit numeric port/);
  assert.throws(() => validateLoopbackUrl('http://user:pass@127.0.0.1:4321/'), /userinfo/);

  const secret = 'ephemeral-test-secret-0123456789abcdef';
  assert.throws(
    () => parseTrace(toNdjson([makeSession({ note: 'http://127.0.0.1:4321/?token=abc' })])),
    /leaks a review link token/,
  );
  assert.throws(
    () => parseTrace(toNdjson([makeSession({ note: 'http://127.0.0.1:4321/#review=abc' })])),
    /leaks a review link token/,
  );
  assert.throws(
    () => parseTrace(toNdjson([makeSession({ note: `leak:${secret}` })]), { secretToken: secret }),
    /leaks the ephemeral session secret/,
  );

  // Verify invokeNativeProbe sends the URL and token only on stdin, never in argv or env.
  const dir = await mkdtemp(join(tmpdir(), 'native-measure-handoff-'));
  cleanup(t, dir);
  const mockProbe = join(dir, 'mock-probe.mjs');
  const tracePath = join(dir, 'trace.ndjson');
  await writeFile(
    mockProbe,
    [
      "import { writeFileSync } from 'node:fs';",
      "let stdin = '';",
      "process.stdin.setEncoding('utf8');",
      "for await (const chunk of process.stdin) stdin += chunk;",
      "const url = stdin.trim();",
      "const token = new URL(url).searchParams.get('token');",
      "if (!token) throw new Error('missing token on stdin');",
      "if (process.argv.join(' ').includes(token)) throw new Error('token leaked in argv');",
      "if (Object.values(process.env).join(' ').includes(token)) throw new Error('token leaked in env');",
      "const outIndex = process.argv.indexOf('--measure-out');",
      "const outPath = process.argv[outIndex + 1];",
      `const events = [`,
      `  ${JSON.stringify(makeSession({ fixtureSize: 'small' }))},`,
      `  ${JSON.stringify(makeLaunch(0))},`,
      `];`,
      "writeFileSync(outPath, events.map(e => JSON.stringify(e)).join('\\n') + '\\n');",
    ].join('\n'),
  );

  const traceText = await invokeNativeProbe({
    binary: process.execPath,
    extraArgs: [mockProbe],
    url: `http://127.0.0.1:51234/?token=${secret}`,
    tracePath,
    size: 'small',
    runs: 1,
  });
  const events = parseTrace(traceText, { secretToken: secret });
  const report = validateAndAggregate(events, { minLaunches: 1 });
  assert.equal(report.budgets.allPassed, true);
});

test('an incomplete native run fails and keeps its partial trace for offline rejection', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'native-measure-incomplete-'));
  cleanup(t, dir);
  const mockProbe = join(dir, 'incomplete-probe.mjs');
  const tracePath = join(dir, 'trace.ndjson');
  await writeFile(
    mockProbe,
    [
      "import { writeFileSync } from 'node:fs';",
      "process.stdin.resume();",
      "process.stdin.on('end', () => {",
      "  const outIndex = process.argv.indexOf('--measure-out');",
      `  const events = [${JSON.stringify(makeSession({ fixtureSize: 'large' }))}, ${JSON.stringify(makeLaunch(0))}];`,
      "  writeFileSync(process.argv[outIndex + 1], events.map(e => JSON.stringify(e)).join('\\n') + '\\n');",
      "  console.error('Measurement rejected: A hunk jump was not painted');",
      "  process.exit(2);",
      "});",
    ].join('\n'),
  );
  await assert.rejects(
    invokeNativeProbe({
      binary: process.execPath,
      extraArgs: [mockProbe],
      url: 'http://127.0.0.1:51234/?token=secret',
      tracePath,
      size: 'large',
      runs: 1,
    }),
    /Native probe failed \(2\): Measurement rejected: A hunk jump was not painted/,
  );
  const partial = await readFile(`${tracePath}.rejected`, 'utf8');
  assert.throws(
    () => validateAndAggregate(parseTrace(partial), { minJumps: 200, minReloads: 10 }),
    /Insufficient jump samples/,
  );
});

test('CLI validates trace offline and exits non-zero on invalid traces', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'native-measure-cli-'));
  cleanup(t, dir);
  const validPath = join(dir, 'valid.ndjson');
  const badPath = join(dir, 'bad.ndjson');
  await writeFile(validPath, toNdjson([makeSession({ fixtureSize: 'small' }), makeLaunch(0)]));
  await writeFile(badPath, toNdjson([makeSession({ appMode: 'synthetic_benchmark' }), makeLaunch(0)]));

  const { stdout, stderr } = await exec(process.execPath, [cli, '--trace', validPath]);
  assert.equal(stderr, '');
  const parsed = JSON.parse(stdout);
  assert.equal(parsed.budgets.allPassed, true);

  await assert.rejects(
    exec(process.execPath, [cli, '--trace', badPath]),
    { code: 1, stderr: /synthetic scroll probe/ },
  );
});
