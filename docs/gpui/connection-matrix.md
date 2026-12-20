# Connection isolation matrix (issue #9)

`native/tests/connection_isolation.rs` exercises the public
`Connection` API against local fake services only. It binds loopback
ports (`127.0.0.1`, plus `::1` where available), records the exact
request line and headers of every request, and replies with queued
JSON. All secrets are synthetic strings defined at the top of the test
file. No production code changed for this ticket.

Run it with:

```sh
cd native
cargo test --locked --test connection_isolation
```

## Scenarios

| Scenario | Fake setup | Expected | Result |
| --- | --- | --- | --- |
| Forwarded port, `127.0.0.1` spelling | Service A on the forwarded port, bystander B on another loopback port | `GET /api/bootstrap` then `GET /api/diff?source=worktree` to A only, `X-Diff-Tool-Token` on both, `Host` is the A endpoint, B receives nothing | Pass |
| Forwarded port, `localhost` spelling | Same, link uses `localhost` | Same as above; the name is pinned to loopback addresses and still reaches only A | Pass |
| IPv6 loopback origin | Service on `[::1]` (skipped with a note if IPv6 loopback is unavailable) | Credentials go only to `[::1]:port`; `Host` is `[::1]:port` | Pass |
| Cross-port redirect | A answers 301/302/303/307/308 with `Location` on B's port | Error `Review service returned an unexpected redirect`; exactly one request to A; B receives nothing; error contains no secret, host, or port | Pass |
| Same-origin relative redirect | A answers 302 with `Location: /api/diff?...` | Same refusal; no second request | Pass |
| Redirect mid-load | Bootstrap succeeds, then `/api/diff` answers 307 to B | Refusal; A saw bootstrap plus diff; B receives nothing | Pass |
| Denial with secret echo, HTTP 401 and 403 | Pi link; error body echoes both secrets (raw and percent-encoded), the loopback host and port, and two URLs | Error contains `[redacted]` and `[url]`; neither secret (raw or encoded), host, port, nor URL host appears. The two intended headers still reach A exactly once each | Pass |
| Unreachable forwarded port | Link points at a just-closed loopback port | Error `Could not reach the review service`; no secret, host, or port in the text | Pass |
| Wrong Pi session, pinned | Bootstrap lists only Pi session B and its turn; link pins session A with its review token | Error `This Pi session is unavailable; reopen the link from Pi`; one bootstrap request only; no diff request | Pass |
| Wrong Pi session, unpinned | Same bootstrap; link has no session and asks for B's turn explicitly | Error `The requested turn is unavailable`; one bootstrap request only | Pass |
| Session exposure, no networking | Bootstrap with Pi A, Pi B, one herdr and one local turn | Unpinned connection exposes only the herdr session and never a Pi turn; a connection pinned to Pi A exposes Pi A plus herdr, and selecting Pi B lists only local turns | Pass |
| Review token gating | Four links against `/api/worktrees`: herdr session with a review fragment, no session with a review fragment, Pi session without a fragment, Pi session with a fragment | `X-Diff-Tool-Review` is sent only in the last case; the token header is always the link's own token; no secret appears in the target | Pass |
| Exact read endpoints | One Pi connection calls `worktrees()`, `refs("feat x")`, then `load()` | Targets are exactly `/api/worktrees`, `/api/refs?q=feat+x`, `/api/bootstrap`, `/api/diff?source=worktree&worktree=%2Ftmp%2Fwork+tree&base=main`; every request is a `GET` with each credential header exactly once, the A `Host`, and no `Authorization`, `Cookie`, or `Origin` header; the ignored `target` parameter never appears | Pass |
| Two connections, one service | Connections with different tokens to the same fake service; the first switches worktree via `with_worktree` | Each request carries only its own connection's token; the switch stays on the same origin and host and does not mutate the original connection; a bystander port receives nothing | Pass |
| Proxy environment | `HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY` (both cases) point at a dead loopback port while the test runs | The direct loopback request still succeeds and carries the token; the proxy is not used | Pass |
| Rejected links | Non-loopback hosts, `https`, userinfo password, non-root path, duplicate `token`, encoded newline in the token, port `0`, IPv4-mapped IPv6, duplicate `review` | Every parse error is rejected before any connection and echoes no secret; the fake service at the would-be target receives zero requests | Pass |

## Findings

No production defect was found in the exercised paths, so no production
fix is proposed from this ticket. Known limits of this coverage:

- The `localhost` pinning test proves requests reach the loopback
  service bound for the test. It cannot control the system resolver, so
  a resolver that returned a non-loopback address is covered only by
  the existing unit tests in `native/src/api.rs`.
- The proxy test sets process environment variables. This is safe here
  because every client in this crate is built with proxies disabled,
  but the test still mutates shared process state for its duration.
- Redaction is checked for secrets echoed in service error bodies and
  for parse and connection failures. It is not checked for secrets in
  successful response bodies, which the client does not surface as text.
- The fake services speak one queued HTTP/1.1 response per connection.
  TLS, HTTP/2, and real SSH forwarding are out of scope; a forwarded
  port is represented by the loopback endpoint it presents locally.
