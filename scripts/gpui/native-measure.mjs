import { execFileSync, fork, spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { access, mkdtemp, readFile, rename, rm, writeFile } from 'node:fs/promises';
import { createInterface } from 'node:readline';
import { cpus, platform, release, tmpdir, totalmem } from 'node:os';
import { join, resolve } from 'node:path';
import { createFixture, fixtureEnv } from './fixture.mjs';

export const PROTOCOL_SCHEMA = 'diff-tool.gpui.measurement.v1';
export const REAL_APP_MODE = 'real_review';
export const EXPECTED_FIRST_FILE = 'src/fixture/file-001.ts';
export const EXPECTED_FIRST_LINE = '// Synthetic TypeScript fixture file 001.';

export const BUDGETS = Object.freeze({
  firstReadablePaintP95Ms: 1000,
  inputToPaintP95Ms: 50,
  scrollFrameP95Ms: 16.7,
  scrollFrameMaxMs: 100,
  nativePeakRssBytes: 300 * 1024 * 1024,
  reloadSustainedGrowthBytes: 16 * 1024 * 1024,
});

const VALID_EVENT_TYPES = new Set(['session', 'launch', 'jump', 'scroll', 'reload']);
const VALID_FIXTURE_SIZES = new Set(['small', 'large']);
const DEFAULT_REFRESH_HZ = 60;
const DEFAULT_REFRESH_TOLERANCE_HZ = 2;
const DEFAULT_PROBE_TIMEOUT_MS = 120_000;
const SYNTHETIC_MODES = new Set(['synthetic_benchmark', 'benchmark', 'synthetic', 'probe']);

function isFiniteNonNegative(value) {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0;
}

function isFinitePositive(value) {
  return typeof value === 'number' && Number.isFinite(value) && value > 0;
}

function isPositiveSafeInteger(value) {
  return typeof value === 'number' && Number.isSafeInteger(value) && value > 0;
}

function isNonNegativeSafeInteger(value) {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

function roundMetric(value) {
  return Math.round(value * 100) / 100;
}

function assertUniqueIndex(seen, index, label) {
  if (!isNonNegativeSafeInteger(index)) {
    throw new Error(`Invalid ${label} index: expected non-negative safe integer, got ${JSON.stringify(index)}`);
  }
  if (seen.has(index)) {
    throw new Error(`Duplicate ${label} index: ${index}`);
  }
  seen.add(index);
}

function assertRefreshRate(actualHz, expectedHz, toleranceHz, context) {
  if (!isFinitePositive(actualHz)) {
    throw new Error(`Invalid ${context} displayRefreshHz: ${JSON.stringify(actualHz)}`);
  }
  if (Math.abs(actualHz - expectedHz) > toleranceHz) {
    throw new Error(
      `Wrong ${context} display refresh rate: ${actualHz} Hz (expected ${expectedHz} Hz +/- ${toleranceHz} Hz)`,
    );
  }
}

function assertWindowForeground(event, label) {
  if (event.windowVisible !== true) {
    throw new Error(`Rejected ${label}: window must be visible (windowVisible must be true)`);
  }
  if (event.windowActive !== true) {
    throw new Error(`Rejected ${label}: window must be active/foreground (windowActive must be true)`);
  }
}

function redactText(text, secretToken) {
  let out = String(text ?? '');
  out = out.replace(/([?&]token=)[^&#\s]+/gi, '$1[REDACTED]');
  out = out.replace(/(#review=)[^&\s]+/gi, '$1[REDACTED]');
  if (secretToken) {
    out = out.replaceAll(secretToken, '[REDACTED]');
  }
  return out;
}

export function percentile(values, p) {
  if (!Array.isArray(values) || values.length === 0) {
    throw new Error('Cannot compute percentile of an empty series');
  }
  if (!isFinitePositive(p) || p > 1) {
    throw new Error(`Invalid percentile p: ${JSON.stringify(p)}`);
  }
  for (const value of values) {
    if (typeof value !== 'number' || !Number.isFinite(value)) {
      throw new Error(`Invalid numeric value in series: ${JSON.stringify(value)}`);
    }
  }
  const sorted = values.toSorted((a, b) => a - b);
  return sorted[Math.ceil(sorted.length * p) - 1];
}

export function summarizeSeries(values) {
  if (!Array.isArray(values) || values.length === 0) {
    throw new Error('Cannot summarize an empty series');
  }
  let sum = 0;
  for (const value of values) {
    if (typeof value !== 'number' || !Number.isFinite(value)) {
      throw new Error(`Invalid numeric value in series: ${JSON.stringify(value)}`);
    }
    sum += value;
  }
  const sorted = values.toSorted((a, b) => a - b);
  return {
    count: sorted.length,
    min: sorted[0],
    p50: sorted[Math.ceil(sorted.length * 0.5) - 1],
    p95: sorted[Math.ceil(sorted.length * 0.95) - 1],
    max: sorted[sorted.length - 1],
    mean: roundMetric(sum / sorted.length),
  };
}

export function validateLoopbackUrl(rawUrl) {
  if (typeof rawUrl !== 'string' || rawUrl.length === 0) {
    throw new Error('Review URL must be a non-empty string');
  }
  let parsed;
  try {
    parsed = new URL(rawUrl);
  } catch {
    throw new Error('Invalid review URL');
  }
  if (parsed.protocol !== 'http:') {
    throw new Error(`Review URL must use http:, got ${parsed.protocol}`);
  }
  if (parsed.hostname !== '127.0.0.1') {
    throw new Error(`Review URL must target 127.0.0.1, got ${parsed.hostname}`);
  }
  if (!/^\d+$/.test(parsed.port)) {
    throw new Error('Review URL must include an explicit numeric port');
  }
  const port = Number(parsed.port);
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    throw new Error(`Review URL port out of range: ${parsed.port}`);
  }
  if (parsed.username || parsed.password) {
    throw new Error('Review URL must not embed userinfo credentials');
  }
  return parsed;
}

export function redactUrl(rawUrl) {
  const parsed = validateLoopbackUrl(rawUrl);
  return `http://127.0.0.1:${parsed.port}`;
}

export function parseTrace(ndjsonText, { secretToken } = {}) {
  if (typeof ndjsonText !== 'string') {
    throw new Error('Trace input must be a string');
  }
  const rawLines = ndjsonText.split(/\r?\n/);
  const events = [];
  for (let i = 0; i < rawLines.length; i++) {
    const line = rawLines[i].trim();
    if (!line) continue;
    const lineNumber = i + 1;
    if (/\?token=|&token=|#review=/i.test(line)) {
      throw new Error(`Trace line ${lineNumber} leaks a review link token or fragment`);
    }
    if (secretToken && line.includes(secretToken)) {
      throw new Error(`Trace line ${lineNumber} leaks the ephemeral session secret`);
    }
    let event;
    try {
      event = JSON.parse(line);
    } catch {
      throw new Error(`Invalid JSON on trace line ${lineNumber}`);
    }
    if (!event || typeof event !== 'object' || Array.isArray(event)) {
      throw new Error(`Trace line ${lineNumber} must be a JSON object`);
    }
    if (event.schema !== PROTOCOL_SCHEMA) {
      throw new Error(
        `Invalid schema on trace line ${lineNumber}: expected ${PROTOCOL_SCHEMA}, got ${JSON.stringify(event.schema)}`,
      );
    }
    if (!VALID_EVENT_TYPES.has(event.type)) {
      throw new Error(`Unknown event type on trace line ${lineNumber}: ${JSON.stringify(event.type)}`);
    }
    events.push(event);
  }
  if (events.length === 0) {
    throw new Error('Trace is empty: expected at least a session event');
  }
  return events;
}

function detectSustainedGrowth(reloadRssBytes) {
  if (reloadRssBytes.length < 2) {
    return { reloadGrowthBytes: 0, sustainedGrowth: false };
  }
  const first = reloadRssBytes[0];
  const last = reloadRssBytes[reloadRssBytes.length - 1];
  const netGrowth = last - first;
  if (reloadRssBytes.length < 4) {
    return { reloadGrowthBytes: netGrowth, sustainedGrowth: false };
  }
  const midpoint = Math.floor(reloadRssBytes.length / 2);
  const firstHalf = reloadRssBytes.slice(0, midpoint);
  const secondHalf = reloadRssBytes.slice(midpoint);
  const firstHalfMean = firstHalf.reduce((a, b) => a + b, 0) / firstHalf.length;
  const secondHalfMean = secondHalf.reduce((a, b) => a + b, 0) / secondHalf.length;
  let nonDecreasingSteps = 0;
  for (let i = 1; i < reloadRssBytes.length; i++) {
    if (reloadRssBytes[i] >= reloadRssBytes[i - 1]) nonDecreasingSteps++;
  }
  const trendRatio = nonDecreasingSteps / (reloadRssBytes.length - 1);
  const sustainedGrowth =
    secondHalfMean - firstHalfMean > BUDGETS.reloadSustainedGrowthBytes &&
    netGrowth > BUDGETS.reloadSustainedGrowthBytes &&
    trendRatio > 0.7;
  return { reloadGrowthBytes: netGrowth, sustainedGrowth };
}

function validateTimedLoadEvent(event, label) {
  assertWindowForeground(event, label);
  if (!isFiniteNonNegative(event.serviceMs)) {
    throw new Error(`Invalid ${label} serviceMs: ${JSON.stringify(event.serviceMs)}`);
  }
  if (!isFiniteNonNegative(event.transferMs)) {
    throw new Error(`Invalid ${label} transferMs: ${JSON.stringify(event.transferMs)}`);
  }
  if (!isFiniteNonNegative(event.decodeMs)) {
    throw new Error(`Invalid ${label} decodeMs: ${JSON.stringify(event.decodeMs)}`);
  }
  if (!isFinitePositive(event.firstReadablePaintMs)) {
    throw new Error(`Invalid ${label} firstReadablePaintMs: ${JSON.stringify(event.firstReadablePaintMs)}`);
  }
  if (!isPositiveSafeInteger(event.responseBytes)) {
    throw new Error(`Invalid ${label} responseBytes: ${JSON.stringify(event.responseBytes)}`);
  }
  if (!isPositiveSafeInteger(event.nativeRssBytes)) {
    throw new Error(`Invalid ${label} nativeRssBytes: ${JSON.stringify(event.nativeRssBytes)}`);
  }
  if (event.serviceRssBytes !== undefined && !isPositiveSafeInteger(event.serviceRssBytes)) {
    throw new Error(`Invalid ${label} serviceRssBytes: ${JSON.stringify(event.serviceRssBytes)}`);
  }
}

export function validateAndAggregate(events, options = {}) {
  if (!Array.isArray(events) || events.length === 0) {
    throw new Error('Trace events must be a non-empty array');
  }
  const {
    expectedRefreshHz = DEFAULT_REFRESH_HZ,
    refreshToleranceHz = DEFAULT_REFRESH_TOLERANCE_HZ,
    minLaunches = 1,
    minJumps = 0,
    minScrollDurationMs = 0,
    minScrollFrames = 0,
    minReloads = 0,
    requireFirstHunk = true,
  } = options;

  if (!isFinitePositive(expectedRefreshHz)) {
    throw new Error(`Invalid expectedRefreshHz: ${JSON.stringify(expectedRefreshHz)}`);
  }
  if (!isFiniteNonNegative(refreshToleranceHz)) {
    throw new Error(`Invalid refreshToleranceHz: ${JSON.stringify(refreshToleranceHz)}`);
  }

  const first = events[0];
  if (!first || typeof first !== 'object' || first.type !== 'session') {
    throw new Error('First trace event must be a session header');
  }
  if (first.schema !== PROTOCOL_SCHEMA) {
    throw new Error(`Invalid session schema: expected ${PROTOCOL_SCHEMA}, got ${JSON.stringify(first.schema)}`);
  }
  if (typeof first.appMode !== 'string' || first.appMode.length === 0) {
    throw new Error('Session appMode is required and must be real_review');
  }
  if (SYNTHETIC_MODES.has(first.appMode)) {
    throw new Error(
      `Rejected appMode "${first.appMode}": synthetic scroll probe cannot be counted as the real app`,
    );
  }
  if (first.appMode !== REAL_APP_MODE) {
    throw new Error(`Rejected appMode "${first.appMode}": expected "${REAL_APP_MODE}"`);
  }
  if (!VALID_FIXTURE_SIZES.has(first.fixtureSize)) {
    throw new Error(`Invalid session fixtureSize: ${JSON.stringify(first.fixtureSize)}`);
  }
  assertRefreshRate(first.displayRefreshHz, expectedRefreshHz, refreshToleranceHz, 'session');
  if (!isFinitePositive(first.displayScale)) {
    throw new Error(`Invalid session displayScale: ${JSON.stringify(first.displayScale)}`);
  }

  const launches = [];
  const jumps = [];
  const scrolls = [];
  const reloads = [];
  const seenLaunchRuns = new Set();
  const seenJumpIndexes = new Set();
  const seenReloadIndexes = new Set();

  for (let i = 1; i < events.length; i++) {
    const event = events[i];
    if (!event || typeof event !== 'object' || Array.isArray(event)) {
      throw new Error(`Trace event at index ${i} must be an object`);
    }
    if (event.schema !== PROTOCOL_SCHEMA) {
      throw new Error(`Invalid schema on event ${i}: expected ${PROTOCOL_SCHEMA}`);
    }
    if (event.type === 'session') {
      throw new Error(`Duplicate session header at event index ${i}`);
    }
    if (event.type === 'launch') {
      assertUniqueIndex(seenLaunchRuns, event.run, 'launch run');
      validateTimedLoadEvent(event, `launch[${event.run}]`);
      if (requireFirstHunk) {
        if (event.firstFile !== EXPECTED_FIRST_FILE) {
          throw new Error(
            `launch[${event.run}] firstFile mismatch: expected ${EXPECTED_FIRST_FILE}, got ${JSON.stringify(event.firstFile)}`,
          );
        }
        if (event.firstLine !== EXPECTED_FIRST_LINE) {
          throw new Error(
            `launch[${event.run}] firstLine mismatch: expected ${JSON.stringify(EXPECTED_FIRST_LINE)}, got ${JSON.stringify(event.firstLine)}`,
          );
        }
      }
      launches.push(event);
    } else if (event.type === 'jump') {
      assertUniqueIndex(seenJumpIndexes, event.index, 'jump');
      assertWindowForeground(event, `jump[${event.index}]`);
      if (event.painted !== true) {
        throw new Error(`Rejected jump[${event.index}]: jump was not painted (painted must be true)`);
      }
      if (!isFiniteNonNegative(event.inputToPaintMs)) {
        throw new Error(`Invalid jump[${event.index}] inputToPaintMs: ${JSON.stringify(event.inputToPaintMs)}`);
      }
      jumps.push(event);
    } else if (event.type === 'scroll') {
      const label = `scroll[${scrolls.length}]`;
      assertWindowForeground(event, label);
      if (event.hiddenFrames !== 0) {
        throw new Error(`Rejected ${label}: hiddenFrames must be 0, got ${JSON.stringify(event.hiddenFrames)}`);
      }
      if (event.inactiveFrames !== 0) {
        throw new Error(`Rejected ${label}: inactiveFrames must be 0, got ${JSON.stringify(event.inactiveFrames)}`);
      }
      assertRefreshRate(event.displayRefreshHz, expectedRefreshHz, refreshToleranceHz, label);
      if (Math.abs(event.displayRefreshHz - first.displayRefreshHz) > refreshToleranceHz) {
        throw new Error(
          `Mismatched ${label} displayRefreshHz: ${event.displayRefreshHz} Hz vs session ${first.displayRefreshHz} Hz`,
        );
      }
      if (!isFinitePositive(event.durationMs)) {
        throw new Error(`Invalid ${label} durationMs: ${JSON.stringify(event.durationMs)}`);
      }
      if (!Array.isArray(event.frameIntervalsMs) || event.frameIntervalsMs.length === 0) {
        throw new Error(`Invalid ${label} frameIntervalsMs: must be a non-empty array`);
      }
      for (let j = 0; j < event.frameIntervalsMs.length; j++) {
        if (!isFinitePositive(event.frameIntervalsMs[j])) {
          throw new Error(
            `Invalid ${label} frameIntervalsMs[${j}]: ${JSON.stringify(event.frameIntervalsMs[j])}`,
          );
        }
      }
      scrolls.push(event);
    } else if (event.type === 'reload') {
      assertUniqueIndex(seenReloadIndexes, event.index, 'reload');
      validateTimedLoadEvent(event, `reload[${event.index}]`);
      if (event.serviceRssBytes === undefined) {
        throw new Error(`reload[${event.index}] is missing required serviceRssBytes`);
      }
      reloads.push(event);
    } else {
      throw new Error(`Unknown event type at index ${i}: ${JSON.stringify(event.type)}`);
    }
  }

  if (launches.length < minLaunches) {
    throw new Error(`Insufficient launch samples: got ${launches.length}, required at least ${minLaunches}`);
  }
  if (jumps.length < minJumps) {
    throw new Error(`Insufficient jump samples: got ${jumps.length}, required at least ${minJumps}`);
  }
  const totalScrollDurationMs = scrolls.reduce((sum, s) => sum + s.durationMs, 0);
  const allFrameIntervals = scrolls.flatMap(s => s.frameIntervalsMs);
  const requiredFrames =
    minScrollDurationMs > 0
      ? Math.max(minScrollFrames, Math.floor((minScrollDurationMs / 1000) * expectedRefreshHz * 0.5))
      : minScrollFrames;
  if (minScrollDurationMs > 0 || minScrollFrames > 0) {
    if (scrolls.length === 0) {
      throw new Error('Missing scroll trace: at least one scroll event is required');
    }
    if (totalScrollDurationMs < minScrollDurationMs) {
      throw new Error(
        `Insufficient scroll duration: got ${totalScrollDurationMs} ms, required at least ${minScrollDurationMs} ms`,
      );
    }
    if (allFrameIntervals.length < requiredFrames) {
      throw new Error(
        `Insufficient scroll frames: got ${allFrameIntervals.length}, required at least ${requiredFrames}`,
      );
    }
  }
  if (reloads.length < minReloads) {
    throw new Error(`Insufficient reload samples: got ${reloads.length}, required at least ${minReloads}`);
  }

  const orderedLaunches = launches.toSorted((a, b) => a.run - b.run);
  const orderedJumps = jumps.toSorted((a, b) => a.index - b.index);
  const orderedReloads = reloads.toSorted((a, b) => a.index - b.index);

  const launchServiceMs = orderedLaunches.map(e => e.serviceMs);
  const launchTransferMs = orderedLaunches.map(e => e.transferMs);
  const launchDecodeMs = orderedLaunches.map(e => e.decodeMs);
  const launchFirstPaintMs = orderedLaunches.map(e => e.firstReadablePaintMs);
  const launchResponseBytes = orderedLaunches.map(e => e.responseBytes);
  const launchNativeRss = orderedLaunches.map(e => e.nativeRssBytes);
  const launchServiceRss = orderedLaunches.filter(e => e.serviceRssBytes !== undefined).map(e => e.serviceRssBytes);

  const reloadServiceMs = orderedReloads.map(e => e.serviceMs);
  const reloadTransferMs = orderedReloads.map(e => e.transferMs);
  const reloadDecodeMs = orderedReloads.map(e => e.decodeMs);
  const reloadFirstPaintMs = orderedReloads.map(e => e.firstReadablePaintMs);
  const reloadResponseBytes = orderedReloads.map(e => e.responseBytes);
  const reloadNativeRss = orderedReloads.map(e => e.nativeRssBytes);
  const reloadServiceRss = orderedReloads.map(e => e.serviceRssBytes);

  const allServiceRss = [...launchServiceRss, ...reloadServiceRss];
  const allResponseBytes = [...launchResponseBytes, ...reloadResponseBytes];
  const nativeLaunchPeakRssBytes = launchNativeRss.length ? Math.max(...launchNativeRss) : 0;
  const nativeReloadPeakRssBytes = reloadNativeRss.length ? Math.max(...reloadNativeRss) : 0;
  const nativePeakRssBytes = Math.max(nativeLaunchPeakRssBytes, nativeReloadPeakRssBytes);
  const servicePeakRssBytes = allServiceRss.length ? Math.max(...allServiceRss) : null;
  const { reloadGrowthBytes, sustainedGrowth } = detectSustainedGrowth(reloadNativeRss);

  const firstPaintSummary = launchFirstPaintMs.length ? summarizeSeries(launchFirstPaintMs) : null;
  const jumpSummary = orderedJumps.length ? summarizeSeries(orderedJumps.map(e => e.inputToPaintMs)) : null;
  const frameSummary = allFrameIntervals.length ? summarizeSeries(allFrameIntervals) : null;
  const stallsOver100Ms = allFrameIntervals.filter(ms => ms > BUDGETS.scrollFrameMaxMs).length;

  const budgets = {
    firstReadablePaint: firstPaintSummary ? firstPaintSummary.p95 <= BUDGETS.firstReadablePaintP95Ms : null,
    inputToPaint: jumpSummary ? jumpSummary.p95 <= BUDGETS.inputToPaintP95Ms : null,
    scrollP95: frameSummary ? frameSummary.p95 <= BUDGETS.scrollFrameP95Ms : null,
    scrollMaxStall: frameSummary ? stallsOver100Ms === 0 : null,
    nativePeakRss: nativePeakRssBytes > 0 ? nativePeakRssBytes <= BUDGETS.nativePeakRssBytes : null,
    noSustainedGrowth: orderedReloads.length >= 4 ? !sustainedGrowth : null,
  };
  budgets.allPassed = Object.values(budgets).every(value => value === null || value === true);

  return {
    schema: PROTOCOL_SCHEMA,
    session: {
      appMode: first.appMode,
      fixtureSize: first.fixtureSize,
      displayRefreshHz: first.displayRefreshHz,
      displayScale: first.displayScale,
    },
    service: {
      launchMs: launchServiceMs.length ? summarizeSeries(launchServiceMs) : null,
      reloadMs: reloadServiceMs.length ? summarizeSeries(reloadServiceMs) : null,
      peakRssBytes: servicePeakRssBytes,
    },
    transfer: {
      launchMs: launchTransferMs.length ? summarizeSeries(launchTransferMs) : null,
      reloadMs: reloadTransferMs.length ? summarizeSeries(reloadTransferMs) : null,
      responseBytes: allResponseBytes.length ? summarizeSeries(allResponseBytes) : null,
    },
    decode: {
      launchMs: launchDecodeMs.length ? summarizeSeries(launchDecodeMs) : null,
      reloadMs: reloadDecodeMs.length ? summarizeSeries(reloadDecodeMs) : null,
    },
    firstReadablePaint: {
      launchMs: firstPaintSummary,
      reloadMs: reloadFirstPaintMs.length ? summarizeSeries(reloadFirstPaintMs) : null,
    },
    inputToPaint: jumpSummary ? { jumpMs: jumpSummary } : null,
    frames: frameSummary
      ? {
          durationMs: totalScrollDurationMs,
          displayRefreshHz: scrolls[0].displayRefreshHz,
          count: allFrameIntervals.length,
          intervalsMs: frameSummary,
          stallsOver100Ms,
          hiddenFrames: 0,
          inactiveFrames: 0,
        }
      : null,
    memory: {
      nativeLaunchPeakRssBytes,
      nativeReloadRssBytes: reloadNativeRss,
      nativePeakRssBytes,
      servicePeakRssBytes,
      reloadGrowthBytes,
      sustainedGrowth,
    },
    budgets,
  };
}

export async function invokeNativeProbe({
  binary,
  extraArgs = [],
  sampleRss,
  url,
  tracePath,
  size,
  runs,
  timeoutMs = DEFAULT_PROBE_TIMEOUT_MS,
  env,
}) {
  validateLoopbackUrl(url);
  if (typeof binary !== 'string' || binary.length === 0) {
    throw new Error('Native probe binary path is required');
  }
  if (!VALID_FIXTURE_SIZES.has(size)) {
    throw new Error(`Invalid fixture size: ${JSON.stringify(size)}`);
  }
  if (!isPositiveSafeInteger(runs)) {
    throw new Error(`Invalid run count: ${JSON.stringify(runs)}`);
  }
  const secretToken = new URL(url).searchParams.get('token');
  if (!secretToken) throw new Error('Missing private measurement token');
  if (!isPositiveSafeInteger(timeoutMs) || timeoutMs > DEFAULT_PROBE_TIMEOUT_MS) throw new Error('Invalid probe timeout');
  const args = [
    ...extraArgs,
    '--measure-link-stdin',
    '--measure-out',
    tracePath,
    '--measure-size',
    size,
    '--measure-runs',
    String(runs),
  ];
  const child = spawn(binary, args, {
    env: env ?? fixtureEnv(),
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  let stderr = '';
  child.stderr.setEncoding('utf8');
  child.stderr.on('data', chunk => {
    stderr = (stderr + chunk).slice(-4000);
  });

  const exited = new Promise((resolveExit, rejectExit) => {
    const timer = setTimeout(() => {
      child.kill('SIGKILL');
      rejectExit(new Error(`Native probe timed out after ${timeoutMs} ms`));
    }, timeoutMs);
    child.once('error', error => {
      clearTimeout(timer);
      rejectExit(error);
    });
    child.once('close', (code, signal) => {
      clearTimeout(timer);
      resolveExit({ code, signal });
    });
  });

  child.stdin.on('error', () => {
    // Process exit status and stderr capture any early-exit error.
  });
  if (sampleRss) {
    let remaining = runs + (size === 'large' ? 10 : 0);
    createInterface({ input: child.stdout }).on('line', line => {
      if (line !== 'measure-rss') return;
      try {
        if (--remaining < 0) throw new Error('Too many samples');
        const [native, service] = sampleRss(child.pid);
        child.stdin.write(`${native} ${service}\n`);
      } catch { child.stdin.end('unavailable\n'); }
    });
    child.stdin.write(`${url}\n`);
  } else {
    child.stdout.resume();
    child.stdin.end(`${url}\n`);
  }

  const { code, signal } = await exited;
  const trace = await readFile(tracePath, 'utf8').catch(() => '');
  if (trace) {
    try { parseTrace(trace, { secretToken }); }
    catch (error) {
      await rm(tracePath, { force: true });
      throw error;
    }
  }
  if (code !== 0) {
    if (trace) await rename(tracePath, `${tracePath}.rejected`);
    const detail = redactText(stderr.trim(), secretToken);
    throw new Error(
      `Native probe failed (${code ?? signal})${detail ? `: ${detail}` : ''}`,
    );
  }
  if (!trace) throw new Error('Native probe returned no trace');
  return trace;
}

// Only the runner knows the two child PIDs. Sample both after each readable
// paint, before another load can begin. Never reuse an earlier RSS value.
function sampleChildren(nativePid, servicePid) {
  if (!['darwin', 'linux'].includes(platform())) throw new Error('RSS sampling needs ps');
  const text = execFileSync('/bin/ps', ['-o', 'pid=,rss=', '-p', `${nativePid},${servicePid}`], {
    encoding: 'utf8', timeout: 1500, killSignal: 'SIGKILL', stdio: ['ignore', 'pipe', 'ignore'],
  });
  const rows = new Map(text.trim().split('\n').map(line => line.trim().split(/\s+/).map(Number)));
  return [nativePid, servicePid].map(pid => {
    const bytes = rows.get(pid) * 1024;
    if (!isPositiveSafeInteger(bytes)) throw new Error('Missing RSS sample');
    return bytes;
  });
}

async function withServer({ entry, repo, token }, fn) {
  const env = {
    ...fixtureEnv(),
    HOST: '127.0.0.1',
    PORT: '0',
    DIFF_TOOL_MANAGED: '1',
    DIFF_TOOL_REPO: repo,
    DIFF_TOOL_HC_COMMAND: join(repo, '.git', 'no-live-agent'),
  };
  if (token) {
    env.DIFF_TOOL_REMOTE_TOKEN = token;
  }
  const server = fork(entry, [], { cwd: repo, env });
  const closed = once(server, 'close');
  try {
    const [port] = await Promise.race([
      once(server, 'message', { signal: AbortSignal.timeout(30_000) }),
      closed.then(() => {
        throw new Error('Server exited before startup');
      }),
    ]);
    if (!isPositiveSafeInteger(port) || port > 65535) throw new Error('Invalid fixture service port');
    return await fn(port, server.pid);
  } finally {
    server.kill('SIGKILL');
    await closed;
  }
}

export async function runNativeMeasurement({
  nativeBin,
  size = 'small',
  runs = size === 'small' ? 20 : 1,
  expectedRefreshHz = DEFAULT_REFRESH_HZ,
  refreshToleranceHz = DEFAULT_REFRESH_TOLERANCE_HZ,
  minLaunches = runs,
  minJumps = size === 'large' ? 200 : 0,
  minScrollDurationMs = size === 'large' ? 30_000 : 0,
  minReloads = size === 'large' ? 10 : 0,
  timeoutMs = DEFAULT_PROBE_TIMEOUT_MS,
}) {
  if (!VALID_FIXTURE_SIZES.has(size)) {
    throw new Error('Fixture size must be "small" or "large"');
  }
  if (!isPositiveSafeInteger(runs)) {
    throw new Error('Run count must be a positive integer');
  }
  await access(nativeBin);
  const entry = new URL('../../dist/server/index.js', import.meta.url);
  await access(entry);

  const outputDir = await mkdtemp(join(tmpdir(), `diff-tool-native-measure-${size}-`));
  const repo = await createFixture(size);
  const secretToken = randomBytes(24).toString('hex');
  try {
    const { redactedUrl, nativeMetrics } = await withServer({ entry, repo, token: secretToken }, async (port, serverPid) => {
      const privateUrl = `http://127.0.0.1:${port}/?token=${secretToken}`;
      const tracePath = join(outputDir, 'trace.ndjson');
      const env = { ...fixtureEnv(), HOME: outputDir, XDG_DATA_HOME: outputDir, APPDATA: outputDir };
      delete env.DIFFTOOL_LSP;
      const traceText = await invokeNativeProbe({
        binary: nativeBin, url: privateUrl, tracePath, size, runs, timeoutMs, env,
        sampleRss: nativePid => sampleChildren(nativePid, serverPid),
      });
      const events = parseTrace(traceText, { secretToken });
      if (events[0].fixtureSize !== size) throw new Error('Unexpected fixture size');
      const metrics = validateAndAggregate(events, {
        expectedRefreshHz,
        refreshToleranceHz,
        minLaunches,
        minJumps,
        minScrollDurationMs,
        minReloads,
      });
      return { redactedUrl: redactUrl(privateUrl), nativeMetrics: metrics };
    });

    const report = {
      schema: PROTOCOL_SCHEMA,
      size,
      runs,
      url: redactedUrl,
      platform: platform(),
      release: release(),
      cpu: cpus()[0]?.model ?? 'unknown',
      memoryBytes: totalmem(),
      node: process.version,
      git: execFileSync('git', ['--version'], { encoding: 'utf8' }).trim(),
      native: nativeMetrics,
      browser: null,
    };
    const serialized = JSON.stringify(report, null, 2) + '\n';
    if (serialized.includes(secretToken)) {
      throw new Error('Refusing to write report: ephemeral secret token detected in output');
    }
    await writeFile(join(outputDir, 'report.json'), serialized);
    return { outputDir, report };
  } finally {
    await rm(repo, { recursive: true, force: true, maxRetries: 3 });
  }
}

function parseCliArgs(argv) {
  const options = {};
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) throw new Error(`Missing value for ${arg}`);
      return argv[++i];
    };
    if (arg === '--trace') options.tracePath = next();
    else if (arg === '--native-bin') options.nativeBin = next();
    else if (arg === '--size') options.size = next();
    else if (arg === '--runs') options.runs = Number(next());
    else if (arg === '--expected-hz') options.expectedRefreshHz = Number(next());
    else if (arg === '--refresh-tolerance-hz') options.refreshToleranceHz = Number(next());
    else if (arg === '--min-launches') options.minLaunches = Number(next());
    else if (arg === '--min-jumps') options.minJumps = Number(next());
    else if (arg === '--min-scroll-ms') options.minScrollDurationMs = Number(next());
    else if (arg === '--min-reloads') options.minReloads = Number(next());
    else throw new Error(`Unknown option: ${arg}`);
  }
  return options;
}

if (process.argv[1] && resolve(process.argv[1]) === import.meta.filename) {
  try {
    const options = parseCliArgs(process.argv.slice(2));
    if (options.tracePath) {
      const text = await readFile(options.tracePath, 'utf8');
      const events = parseTrace(text);
      const report = validateAndAggregate(events, options);
      console.log(JSON.stringify(report, null, 2));
    } else if (options.nativeBin) {
      const { outputDir, report } = await runNativeMeasurement(options);
      console.log('Artifacts:', outputDir);
      console.log(JSON.stringify(report, null, 2));
    } else {
      throw new Error(
        'Usage: node scripts/gpui/native-measure.mjs --trace <path> [limits] | --native-bin <path> --size small|large --runs <n>',
      );
    }
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
