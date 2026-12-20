# Browser baseline · A1

Use the [review sketches](review-flow.md) for design discussions. Measure the **existing browser**, not the proposed shortcuts or controls.

## Run locally

Use Node 24 or newer, Git and an installed Chromium-based browser. Run from the repository root.

1. Run `npm ci`.
2. Run `npm run build` after each app change.
3. Set `BASELINE_BROWSER` to the browser executable. Choose the command for your shell below.
4. Run `npm run baseline -- small 20` for startup samples.
5. Run `npm run baseline -- large 1` for a large-review smoke test.

macOS example:

```sh
export BASELINE_BROWSER='/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'
```

Windows PowerShell example:

```powershell
$env:BASELINE_BROWSER = @(${env:ProgramFiles(x86)}, $env:ProgramFiles) |
  ForEach-Object { Join-Path $_ 'Microsoft\Edge\Application\msedge.exe' } |
  Where-Object { Test-Path $_ } | Select-Object -First 1
```

The runner starts a private browser profile and a temporary loopback service. It disables Herdr and uses synthetic files only. No feedback leaves the review. Find screenshots and `report.json` in the printed temporary directory. Remove that directory when finished.

| Fixture | New files | Added lines per file | Total additions |
| --- | ---: | ---: | ---: |
| small | 50 | 100 | 5,000 |
| large | 500 | 200 | 100,000 |

To inspect a fixture separately, run `node scripts/gpui/fixture.mjs small` or `node scripts/gpui/fixture.mjs large`. The standalone generator leaves its printed repository on disk. Use only that disposable repository for manual checks.

## Reproduce the review

1. Open the worktree comparison in **File** and **Unified** mode.
2. Select **Copy prompt manually**. This stands in for a disconnected agent.
3. Click **+** on line 1 of `src/fixture/file-001.ts`.
4. Press Shift+Tab in the composer to switch to **Ask clarification**.
5. Type “Why is each fixture file numbered?”
6. Click **Add to batch**, then reload.
7. Verify the question still says **Draft** under the same line. Do not send it.

The runner checks these steps on the last launch. It does not measure agent delivery or answer latency.

## Local results · app revision `3c0174c`

macOS 27.3, Apple M6, 32 GiB, Node 26.13.1, Git 2.56.1, headless Brave (Chromium 159.0.8154.113). Viewport: 1280 × 800 at 1×.

| Fixture | Fresh launches | First readable line | Draft after reload |
| --- | ---: | --- | --- |
| Small | 20 | 478 ms p95 (nearest rank) | Passed |
| Large | 2 separate smoke runs | 680 ms and 1,054 ms | Passed both times |

Small samples in launch order, in milliseconds:

```text
526 422 427 411 440 424 435 421 418 411 429 420 411 433 420 406 478 415 424 427
```

[First review](first-review.png) · [Draft after reload](draft-after-reload.png)

These are browser observations, not GPUI results. Runs on the planned 16 GiB reference hardware remain open.

[CI smoke checks](https://github.com/danielschafi/diff-tool/actions/runs/50614044102) also restored the same draft on Windows and macOS. Each runner launched Chrome 159 once. The Windows VM took 9,155 ms and the macOS VM took 2,995 ms. These single samples on different hosts are not performance comparisons.

## Compare runs

Keep the same browser version, host, display settings and power mode. Report each OS separately. The service is already running. Browser launch includes process and profile startup. A frame callback estimates readiness; it cannot prove when the display presented pixels. Do not compare this number to a native render-only timer.
