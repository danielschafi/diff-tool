# Herdr connector

`HerdrClient` talks to the current Herdr core through `hc connect` using line-delimited JSON-RPC. It is optional: Git review and copyable feedback do not require `hc`.

```ts
import { HerdrClient } from './client.ts';

const hc = new HerdrClient();
try {
  const terminals = await hc.listTerminals();
  const selected = terminals.find((terminal) => terminal.address === 't1');
  if (selected?.status?.state === 'idle') {
    await hc.sendWhenIdle(selected.address, 'Review feedback with anchored code context');
  }
} finally {
  hc.close();
}
```

Pin the user's chosen terminal ID. `sendWhenIdle` adds Herdr's atomic `if: "idle"` precondition; if it fails, keep the item queued and retry after status changes. Never retarget another terminal automatically. A successful send reports turn metadata, **not** the agent's answer. The agent answer/reply hook must submit tagged text separately.

In plain mode, `events.subscribe` makes its connection notification-only after the subscribe response. Use a separate `HerdrClient` instance for events if needed, leaving the request client free for `terminal.list` and `terminal.send`.

The mock test uses `mock-hc.mjs`, so it can run without Herdr installed:

```sh
npx tsx --test integrations/herdr/client.test.ts
```

Protocol references: [Herdr core API](https://github.com/herdrdev/herdr-core/blob/master/schema/README.md) and [OpenRPC schema](https://github.com/herdrdev/herdr-core/blob/master/schema/hc.openrpc.json).
