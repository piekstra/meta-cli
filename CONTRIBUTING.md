# Contributing

- `make verify` before every push: fmt, clippy with warnings denied, the
  offline tests, and the smoke run. CI runs the same.
- Tests never reach Meta or the Keychain (AGENTS.md, "Tests are offline").
  A new endpoint gets an invented fixture in `tests/fixtures/graph` or
  `tests/fixtures/threads`, and a route in the stand-in
  (`tests/support/mod.rs`).
- A change to a request updates `docs/api.md` in the same commit; a change
  to a JSON document updates `docs/contract.md`.
- Pull requests are squash-merged after review and green checks.
