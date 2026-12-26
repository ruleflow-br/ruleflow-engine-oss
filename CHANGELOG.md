# Changelog

## 0.12.2 — resumable workflow debugger

- Add awaitable interpreter checkpoints with exact scoped state snapshots before steps and after trace operations.
- Pause and resume the same execution, with no replay, new engine dependency, or async runtime requirement for synchronous callers.
- Keep the existing model, trace, observer and Rust 1.88 contract unchanged.

## 0.12.1 — live workflow observation

- Add synchronous, deterministic step-start and step-trace events with exact parallel scope paths.
- Preserve the existing simulation APIs, JSON model, final trace and Rust 1.88 minimum.
- Deliver trace events before uncaught evaluation errors without adding runtime dependencies.

## [0.12.0](https://github.com/ruleflow-br/ruleflow-engine-oss/releases/tag/v0.12.0) — first open-source release

- Adopt Apache-2.0 for the ten engine workspace crates.
- Remove the unmaintained Chrono dependency and introduce the engine-owned
  `RuleFlowDate` type, backed by `time`.
- Preserve the RuleFlow Model version, JSON date representation, date
  ordering, and signed calendar-day difference. See
  [the date migration guide](docs/date-migration.md) for the Rust API change.
- Set the workspace minimum Rust version to 1.88.
- Upgrade affected Tokio, serde_json and pin-project-lite versions, enforce
  dependency, license and secret checks, and add regression testing.
- Retain `publish = false`; this is not a crates.io release.

Published after native, minimum-toolchain, WASM and security checks. Earlier private tags remain untouched.
