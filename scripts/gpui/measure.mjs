import { randomUUID } from 'node:crypto';
import { mkdir, writeFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { chromium } from 'playwright-core';

const VIEWPORT = { width: 1280, height: 800 };
const WAIT_MS = 20_000;
const LAUNCH_TIMEOUT_MS = 20_000;
const DEFAULT_RUNS = 20;

function requireLocalUrl(value) {
  let url;
  try {
    url = new URL(value);
  } catch {
    throw new Error('measure: url must be a valid http(s) URL');
  }
  if (url.protocol !== 'http:' && url.protocol !== 'https:') {
    throw new Error('measure: url must use http or https');
  }
  if (url.username || url.password) {
    throw new Error('measure: url must not include credentials');
  }
  const host = url.hostname.toLowerCase();
  if (!['localhost', '127.0.0.1', '::1', '[::1]'].includes(host)) {
    throw new Error('measure: url must target a local loopback host (synthetic fixture only)');
  }
  return url.href;
}

async function openPage(executablePath) {
  const launchOptions = { headless: true, timeout: LAUNCH_TIMEOUT_MS };
  if (executablePath) launchOptions.executablePath = executablePath;
  const browser = await chromium.launch(launchOptions);
  try {
    const context = await browser.newContext({
      viewport: VIEWPORT,
      deviceScaleFactor: 1,
      isMobile: false,
      hasTouch: false,
    });
    context.setDefaultTimeout(WAIT_MS);
    context.setDefaultNavigationTimeout(WAIT_MS);
    const page = await context.newPage();
    return { browser, page };
  } catch (error) {
    await browser.close().catch(() => {});
    throw error;
  }
}

async function closeBrowser(browser) {
  if (!browser) return;
  try {
    await browser.close();
  } catch {
    // Keep the original failure; cleanup is best effort.
  }
}

async function waitForPaintedFrames(page) {
  await page.evaluate(() => new Promise((done) => {
    const timer = setTimeout(done, 1000);
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        clearTimeout(timer);
        done();
      });
    });
  }));
}

async function waitForReadableHunk(page) {
  await page.waitForFunction(() => {
    const lines = document.querySelectorAll('.hunk .diff-line');
    for (const line of lines) {
      const code = line.querySelector('code');
      if (!code || !code.textContent.trim()) continue;
      const rect = line.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) continue;
      if (rect.bottom <= 0 || rect.right <= 0 || rect.top >= innerHeight || rect.left >= innerWidth) continue;
      const style = getComputedStyle(line);
      if (style.display === 'none' || style.visibility === 'hidden' || Number(style.opacity) === 0) continue;
      return true;
    }
    return false;
  }, undefined, { timeout: WAIT_MS, polling: 'raf' });
  await waitForPaintedFrames(page);
}

async function ensureDraftTarget(page) {
  const select = page.locator('select[aria-label="Agent session"]');
  if (!(await select.count()) || (await select.inputValue()) !== '') return;
  const values = await select.locator('option').evaluateAll((options) => options.map((option) => option.value));
  const next = values.includes('__copy_prompt__') ? '__copy_prompt__' : values.find(Boolean);
  if (!next) throw new Error('measure: no agent target is available to save a draft');
  await select.selectOption(next);
  await page.waitForFunction(() => {
    const value = document.querySelector('select[aria-label="Agent session"]')?.value;
    return typeof value === 'string' && value !== '';
  }, undefined, { timeout: WAIT_MS });
}

async function pickDraftLine(page) {
  const target = await page.evaluate(() => {
    const candidates = [];
    const lines = [...document.querySelectorAll('.diff-line')];
    for (let index = 0; index < lines.length; index += 1) {
      const line = lines[index];
      const kind = line.classList.contains('line-add') ? 'add'
        : line.classList.contains('line-delete') ? 'delete'
          : line.classList.contains('line-context') ? 'context'
            : '';
      if (!kind) continue;
      const code = line.querySelector('code');
      if (!code || !code.textContent.trim()) continue;
      if (!line.querySelector('button.line-add')) continue;
      const section = line.closest('.file-section');
      candidates.push({
        index,
        kind,
        text: code.textContent,
        oldNumber: (line.querySelector('.old-number')?.textContent || '').trim(),
        newNumber: (line.querySelector('.new-number')?.textContent || '').trim(),
        filePath: section?.querySelector('.file-heading-path')?.getAttribute('title') || '',
      });
    }
    return candidates.find((candidate) => candidate.kind === 'add' || candidate.kind === 'delete')
      || candidates.find((candidate) => candidate.kind === 'context')
      || null;
  });
  if (!target) throw new Error('measure: no commentable line found to save a draft');
  return target;
}

export async function measure({ url, executablePath, outputDir, runs = DEFAULT_RUNS } = {}) {
  const localUrl = requireLocalUrl(url);
  if (typeof outputDir !== 'string' || !outputDir.trim()) throw new Error('measure: outputDir is required');
  if (executablePath != null && (typeof executablePath !== 'string' || !executablePath.trim())) {
    throw new Error('measure: executablePath must be a nonempty string when provided');
  }
  if (!Number.isInteger(runs) || runs < 1) throw new Error('measure: runs must be a positive integer');

  const outDir = resolve(outputDir);
  await mkdir(outDir, { recursive: true });

  const samplesMs = [];
  for (let run = 0; run < runs; run += 1) {
    const started = performance.now();
    const { browser, page } = await openPage(executablePath);
    try {
      await page.goto(localUrl, { waitUntil: 'domcontentloaded', timeout: WAIT_MS });
      await waitForReadableHunk(page);
      samplesMs.push(Number((performance.now() - started).toFixed(2)));
    } finally {
      await closeBrowser(browser);
    }
  }
  const sorted = [...samplesMs].sort((a, b) => a - b);
  const p95Ms = sorted[Math.max(0, Math.ceil(sorted.length * 0.95) - 1)];

  const firstReviewPath = join(outDir, 'first-review.png');
  const draftPath = join(outDir, 'draft-after-reload.png');
  const metricsPath = join(outDir, 'metrics.json');
  const draftBody = `A1 browser smoke draft ${randomUUID().slice(0, 8)}: verify this line and text after reload.`;

  const evidence = await openPage(executablePath);
  let draft;
  try {
    const { page } = evidence;
    await page.goto(localUrl, { waitUntil: 'domcontentloaded', timeout: WAIT_MS });
    await waitForReadableHunk(page);
    await page.screenshot({ path: firstReviewPath });

    await ensureDraftTarget(page);
    const target = await pickDraftLine(page);
    const targetLine = page.locator('.diff-line').nth(target.index);
    await targetLine.hover();
    await targetLine.locator('button.line-add').click();

    const composer = page.locator('.composer');
    await composer.waitFor({ state: 'visible' });
    await composer.locator('textarea').fill(draftBody);
    await composer.getByRole('button', { name: 'Add to batch' }).click();
    await page.waitForFunction((body) => {
      return [...document.querySelectorAll('.note-card .note-text')].some((el) => el.textContent === body);
    }, draftBody, { timeout: WAIT_MS });

    await page.reload({ waitUntil: 'domcontentloaded', timeout: WAIT_MS });
    await waitForReadableHunk(page);
    await page.waitForFunction((body) => {
      return [...document.querySelectorAll('.note-card .note-text')].some((el) => el.textContent === body);
    }, draftBody, { timeout: WAIT_MS });

    const verification = await page.evaluate(({ body, lineInfo }) => {
      const card = [...document.querySelectorAll('.note-card')]
        .find((el) => el.querySelector('.note-text')?.textContent === body);
      if (!card) return { found: false };
      const wrap = card.closest('.diff-line-wrap');
      const line = wrap?.querySelector('.diff-line');
      const numberText = (el) => (el?.textContent || '').trim();
      const kind = line
        ? line.classList.contains('line-add') ? 'add'
          : line.classList.contains('line-delete') ? 'delete'
            : line.classList.contains('line-context') ? 'context' : ''
        : '';
      return {
        found: true,
        status: card.querySelector('.note-status')?.textContent?.trim() || '',
        sameFile: lineInfo.filePath === (wrap?.closest('.file-section')?.querySelector('.file-heading-path')?.getAttribute('title') || ''),
        lineMatches: !!line &&
          numberText(line.querySelector('.old-number')) === lineInfo.oldNumber &&
          numberText(line.querySelector('.new-number')) === lineInfo.newNumber &&
          kind === lineInfo.kind,
        textMatches: !!line && line.querySelector('code')?.textContent === lineInfo.text,
      };
    }, { body: draftBody, lineInfo: target });

    if (!verification.found || !verification.sameFile || !verification.lineMatches ||
        !verification.textMatches || verification.status !== 'Draft') {
      throw new Error(`measure: saved inline draft verification failed: ${JSON.stringify(verification)}`);
    }

    draft = {
      verified: true,
      body: draftBody,
      file: target.filePath,
      kind: target.kind,
      oldLine: target.oldNumber ? Number(target.oldNumber) : null,
      newLine: target.newNumber ? Number(target.newNumber) : null,
      status: verification.status,
      lineMatched: verification.lineMatches,
      textMatched: verification.textMatches,
    };

    await page.evaluate((body) => {
      const card = [...document.querySelectorAll('.note-card')]
        .find((el) => el.querySelector('.note-text')?.textContent === body);
      card?.scrollIntoView({ block: 'center' });
    }, draftBody);
    await waitForPaintedFrames(page);
    await page.screenshot({ path: draftPath });
  } finally {
    await closeBrowser(evidence.browser);
  }

  const metrics = {
    ok: true,
    url: localUrl,
    viewport: { ...VIEWPORT },
    runs,
    samplesMs,
    p95Ms,
    p95Method: 'nearest-rank',
    paintedFrameProxy: 'double requestAnimationFrame after first readable hunk line',
    draft,
    artifacts: {
      firstReview: firstReviewPath,
      savedDraftAfterReload: draftPath,
      metrics: metricsPath,
    },
  };
  await writeFile(metricsPath, `${JSON.stringify(metrics, null, 2)}\n`, 'utf8');
  return metrics;
}
