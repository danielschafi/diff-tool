import assert from 'node:assert/strict';
import { join } from 'node:path';
import { chromium } from 'playwright-core';

const viewport = { width: 1280, height: 800 };
const file = 'src/fixture/file-001.ts';
const firstLine = '// Synthetic TypeScript fixture file 001.';

async function readableHunk(page) {
  await page.waitForFunction(text => {
    const code = document.querySelector('.hunk .diff-line code');
    if (code?.textContent !== text || !code.checkVisibility()) return false;
    const rect = code.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0 && rect.top >= 0 && rect.bottom <= innerHeight
      && rect.left >= 0 && rect.left < innerWidth;
  }, firstLine);
  // Two frame callbacks provide a paint opportunity, not a hardware presentation timestamp.
  await page.evaluate(() => new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('No animation frames')), 3000);
    requestAnimationFrame(() => requestAnimationFrame(() => {
      clearTimeout(timer);
      resolve();
    }));
  }));
}

async function verifyDraft(page, outputDir) {
  await page.screenshot({ path: join(outputDir, 'first-review.png') });
  const session = page.getByLabel('Agent session');
  if (await session.inputValue() !== '__copy_prompt__') await session.selectOption('__copy_prompt__');
  const button = page.getByRole('button', { name: `Add comment on ${file} line 1`, exact: true });
  await button.hover();
  await button.click();
  const composer = page.locator('.composer');
  const input = composer.locator('textarea');
  await input.press('Shift+Tab');
  const question = 'Why is each fixture file numbered?';
  await input.fill(question);
  await composer.getByRole('button', { name: 'Add to batch' }).click();
  const row = page.locator('.diff-line-wrap').filter({ has: button });
  const card = row.locator('.note-card.note-question');
  await card.waitFor();
  await page.reload({ waitUntil: 'domcontentloaded' });
  await readableHunk(page);
  await card.waitFor();
  assert.equal(await row.locator('code').textContent(), firstLine);
  assert.equal(await card.locator('.note-text').textContent(), question);
  assert.equal(await card.locator('.note-status').textContent(), 'Draft');
  await card.scrollIntoViewIfNeeded();
  await page.screenshot({ path: join(outputDir, 'draft-after-reload.png') });
  return { file, newLine: 1, question, status: 'Draft' };
}

export async function measure({ url, executablePath, outputDir, runs }) {
  assert.match(url, /^http:\/\/127\.0\.0\.1:\d+$/);
  const samplesMs = [];
  let browserVersion, draft;
  for (let i = 0; i < runs; i++) {
    const start = performance.now();
    const browser = await chromium.launch({ executablePath, headless: true });
    try {
      const page = await browser.newPage({ viewport, deviceScaleFactor: 1 });
      page.setDefaultTimeout(30_000);
      await page.goto(url, { waitUntil: 'domcontentloaded' });
      await readableHunk(page);
      samplesMs.push(Math.round(performance.now() - start));
      if (i === runs - 1) {
        browserVersion = browser.version();
        draft = await verifyDraft(page, outputDir);
      }
    } finally {
      await browser.close();
    }
  }
  const p95Ms = samplesMs.toSorted((a, b) => a - b)[Math.ceil(runs * 0.95) - 1];
  return { browserVersion, viewport, samplesMs, p95Ms, draft };
}
