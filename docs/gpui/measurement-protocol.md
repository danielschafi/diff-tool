# GPUI real-review measurement protocol

This protocol defines how [`scripts/gpui/native-measure.mjs`](../../scripts/gpui/native-measure.mjs) runs and validates performance traces from the real GPUI review window. It reuses [`scripts/gpui/fixture.mjs`](../../scripts/gpui/fixture.mjs) for deterministic Git fixtures and [`scripts/gpui/measure.mjs`](../../scripts/gpui/measure.mjs) for optional side-by-side browser baselines.

The synthetic scroll probe (`--benchmark <path>` in [native/README.md](../../native/README.md)) measures generated rows without HTTP, decoding, or real review state. It never counts as a real-app measurement.

Live native instrumentation of this protocol belongs to issue `#19` (`B-probe`).

## Private link handoff

The runner starts a disposable loopback Node service with a fresh ephemeral `DIFF_TOOL_TOKEN` per run. It launches the native binary with these flags:

```text
--measure-link-stdin --measure-out <tracePath> --measure-size <small|large> --measure-runs <n>
```

Rules for the link handoff:

1. Accept only `http://127.0.0.1:<port>` with an explicit numeric port and no userinfo credentials.
2. Send the full review URL (`http://127.0.0.1:<port>/?token=<ephemeral>`) only over `stdin`, terminated by a newline, and close `stdin` immediately.
3. Never place the URL, `?token=`, or `#review=` in command-line arguments, environment variables, stderr logs, NDJSON traces, or `report.json`.
4. `parseTrace()` rejects any trace line that contains `?token=`, `&token=`, `#review=`, or the ephemeral session secret.
5. `runNativeMeasurement()` verifies the serialized `report.json` does not contain the ephemeral secret before writing it.

When `--browser-bin` is passed, the runner runs [`measure.mjs`](../../scripts/gpui/measure.mjs) against a separate tokenless loopback server on the same fixture. That keeps `measure.mjs` unchanged and prevents draft writes or credentials from crossing between clients.

## NDJSON trace format

Every trace file is UTF-8 newline-delimited JSON. Every line is a JSON object with:

- `schema`: must equal `"diff-tool.gpui.measurement.v1"`
- `type`: one of `"session"`, `"launch"`, `"jump"`, `"scroll"`, `"reload"`

The first event must be a single `session` header. Duplicate `session` headers are rejected.

### `session`

| Field | Type | Rule |
| --- | --- | --- |
| `schema` | string | `"diff-tool.gpui.measurement.v1"` |
| `type` | string | `"session"` |
| `appMode` | string | Must be `"real_review"`. Synthetic modes (`"synthetic_benchmark"`, `"benchmark"`, `"synthetic"`, `"probe"`) are rejected. |
| `fixtureSize` | string | `"small"` or `"large"` |
| `displayRefreshHz` | number | Positive finite number within `±refreshToleranceHz` (default `±2`) of `expectedRefreshHz` (default `60`). |
| `displayScale` | number | Positive finite number (for example `1`, `1.25`, `1.5`, or `2`). |

### `launch`

One event per cold process launch.

| Field | Type | Rule |
| --- | --- | --- |
| `run` | integer | Unique non-negative safe integer |
| `windowVisible` | boolean | Must be `true` |
| `windowActive` | boolean | Must be `true` |
| `firstFile` | string | Must equal `"src/fixture/file-001.ts"` when `requireFirstHunk` is `true` |
| `firstLine` | string | Must equal `"// Synthetic TypeScript fixture file 001."` when `requireFirstHunk` is `true` |
| `serviceMs` | number | Finite `>= 0`; server diff build time |
| `transferMs` | number | Finite `>= 0`; HTTP transfer time |
| `decodeMs` | number | Finite `>= 0`; JSON/wire decode time |
| `firstReadablePaintMs` | number | Finite `> 0`; process start to first readable hunk paint |
| `responseBytes` | integer | Positive safe integer |
| `nativeRssBytes` | integer | Positive safe integer |
| `serviceRssBytes` | integer | Optional; when present, positive safe integer |

### `jump`

One event per keyboard jump action in the large review.

| Field | Type | Rule |
| --- | --- | --- |
| `index` | integer | Unique non-negative safe integer |
| `windowVisible` | boolean | Must be `true` |
| `windowActive` | boolean | Must be `true` |
| `painted` | boolean | Must be `true` |
| `inputToPaintMs` | number | Finite `>= 0`; key press to painted selection |

### `scroll`

One or more continuous foreground scroll segments.

| Field | Type | Rule |
| --- | --- | --- |
| `windowVisible` | boolean | Must be `true` |
| `windowActive` | boolean | Must be `true` |
| `hiddenFrames` | integer | Must be `0` |
| `inactiveFrames` | integer | Must be `0` |
| `displayRefreshHz` | number | Within `±refreshToleranceHz` of `expectedRefreshHz` and of `session.displayRefreshHz` |
| `durationMs` | number | Finite `> 0` |
| `frameIntervalsMs` | number[] | Non-empty array of positive finite frame intervals |

### `reload`

One event per reload in the memory-stability sequence.

| Field | Type | Rule |
| --- | --- | --- |
| `index` | integer | Unique non-negative safe integer |
| `windowVisible` | boolean | Must be `true` |
| `windowActive` | boolean | Must be `true` |
| `serviceMs` | number | Finite `>= 0` |
| `transferMs` | number | Finite `>= 0` |
| `decodeMs` | number | Finite `>= 0` |
| `firstReadablePaintMs` | number | Finite `> 0` |
| `responseBytes` | integer | Positive safe integer |
| `nativeRssBytes` | integer | Positive safe integer |
| `serviceRssBytes` | integer | Required positive safe integer |

### Minimal valid example

```json
{"schema":"diff-tool.gpui.measurement.v1","type":"session","appMode":"real_review","fixtureSize":"small","displayRefreshHz":60,"displayScale":2}
{"schema":"diff-tool.gpui.measurement.v1","type":"launch","run":0,"windowVisible":true,"windowActive":true,"firstFile":"src/fixture/file-001.ts","firstLine":"// Synthetic TypeScript fixture file 001.","serviceMs":40,"transferMs":8,"decodeMs":12,"firstReadablePaintMs":180,"responseBytes":512000,"nativeRssBytes":115343360,"serviceRssBytes":67108864}
```

## Separated report sections

`validateAndAggregate()` outputs nearest-rank percentiles (`min`, `p50`, `p95`, `max`, `mean`, `count`) matching [`measure.mjs`](../../scripts/gpui/measure.mjs):

- `service`: `launchMs`, `reloadMs`, `peakRssBytes`
- `transfer`: `launchMs`, `reloadMs`, `responseBytes`
- `decode`: `launchMs`, `reloadMs`
- `firstReadablePaint`: `launchMs`, `reloadMs`
- `inputToPaint`: `jumpMs` (or `null` if no jumps ran)
- `frames`: `durationMs`, `displayRefreshHz`, `count`, `intervalsMs`, `stallsOver100Ms`, `hiddenFrames`, `inactiveFrames` (or `null` if no scroll segment ran)
- `memory`: `nativeLaunchPeakRssBytes`, `nativeReloadRssBytes`, `nativePeakRssBytes`, `servicePeakRssBytes`, `reloadGrowthBytes`, `sustainedGrowth`
- `budgets`: boolean per checked phase (`null` when omitted) and `allPassed`

## Performance budgets

Budgets match the targets in `RUST_GPUI_PORT.md` (branch `docs/rust-gpui-port`):

| Metric | Budget |
| --- | --- |
| First readable paint (p95, small, 20 launches) | `<= 1000 ms` |
| Input-to-paint jump (p95, large, 200 jumps) | `<= 50 ms` |
| Scroll frame interval (p95, large, 30 s at 60 Hz) | `<= 16.7 ms` |
| Scroll stalls over 100 ms | `0` |
| Native peak resident memory | `<= 300 MiB` (`314572800` bytes) |
| Sustained reload RSS growth | `false` |

`sustainedGrowth` is evaluated when at least 4 reload samples exist. It is `true` only when all three conditions hold:

1. Second-half mean RSS minus first-half mean RSS exceeds `16 MiB`.
2. Last reload RSS minus first reload RSS exceeds `16 MiB`.
3. More than 70% of adjacent reload steps are non-decreasing.

## Rejection rules

The validator rejects:

- Any `appMode` other than `"real_review"`, including synthetic scroll probe modes.
- Hidden or inactive windows (`windowVisible !== true` or `windowActive !== true`).
- Any scroll segment with `hiddenFrames !== 0` or `inactiveFrames !== 0`.
- Display refresh rates outside `expectedRefreshHz ± refreshToleranceHz`, or mismatched between `session` and `scroll`.
- Missing or short sample counts (`minLaunches`, `minJumps`, `minScrollDurationMs`, `minScrollFrames`, `minReloads`). When `minScrollDurationMs > 0`, the runner requires at least `floor((minScrollDurationMs / 1000) * expectedRefreshHz * 0.5)` frames.
- Duplicate `run` or `index` values.
- Unpainted jumps (`painted !== true`).
- Wrong `firstFile` or `firstLine` when `requireFirstHunk` is enabled.
- Empty input, invalid JSON, wrong schema, unknown event type, negative or non-finite timings, or missing `serviceRssBytes` on reload events.
- Any trace line leaking `?token=`, `&token=`, `#review=`, or the ephemeral session secret.

## CLI usage

Validate an existing trace offline:

```sh
node scripts/gpui/native-measure.mjs --trace /path/to/trace.ndjson \
  --expected-hz 60 \
  --min-launches 1 \
  --min-jumps 200 \
  --min-scroll-ms 30000 \
  --min-reloads 10
```

Run the live runner against an instrumented native binary (available after `#19`):

```sh
node scripts/gpui/native-measure.mjs \
  --native-bin native/target/release/diff-tool-native \
  --size small \
  --runs 20
```

Add `--browser-bin <path>` to capture a side-by-side browser baseline in the same report.

## Tests

Run the synthetic test suite from the repository root:

```sh
node --test scripts/gpui/*.test.mjs
```
