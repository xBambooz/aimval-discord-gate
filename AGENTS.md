# AimVal Discord gate

Protect the server gate without downtime or accidentally unlocking players. A network failure is not proof of membership; enforce policy inside the WASM plugin and validate identity at the out-of-sandbox bridge.

Use concrete goals and prove observable behavior. Prefer deletion, clear names and direct types over explanations or special cases. Turn repeated review findings into executable checks; keep comments for external contracts, licenses, and public interfaces. Keep worktrees separate, open focused PRs to the active development branch, and report actual evidence rather than inferred deployment.

Verify: `node --test bridge/discord-gate-bridge.test.mjs`, `cargo test --release`, and `cargo build --target wasm32-wasip2 --release`. For the real packaging/validation path see [README](README.md). Test Discord responses with injected fixtures, never live users or credentials. Verify membership commands, lock/unlock behavior, and pending screening.
