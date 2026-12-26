# Changelog

## 0.12.0 — open-source release candidate

- Adopt Apache-2.0 for the ten engine workspace crates.
- Remove the unmaintained Chrono dependency and introduce the engine-owned
  `RuleFlowDate` type, backed by `time`.
- Preserve the RuleFlow Model version, JSON date representation, date
  ordering, and signed calendar-day difference. See
  [the date migration guide](docs/date-migration.md) for the Rust API change.
- Set the workspace minimum Rust version to 1.88.
- Upgrade affected Tokio, serde_json and pin-project-lite versions, enforce
  dependency, license and secret checks, and add regression testing.
- Retain `publish = false`; this candidate is not a crates.io release.

The public release tag must be created only after the reviewed release gates
are satisfied. Earlier private tags remain untouched.
