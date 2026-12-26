# Contributing to RuleFlow Engine

Thanks for helping improve RuleFlow Engine.

## Development

- Install stable Rust using rustup.
- Create a focused branch from `main`.
- Add regression tests for changes in behavior, and keep fixtures synthetic.
- Run:
  ```sh
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets --locked -- -D warnings
  cargo test --workspace --locked
  rustup target add wasm32-unknown-unknown
  cargo build --locked -p ruleflow-engine --target wasm32-unknown-unknown
  cargo deny check
  ```
- Submit a pull request describing the change, motivation, tests, and compatibility impact.

## Design principles

Keep evaluation deterministic and pure; isolate I/O in adapters. Preserve
decimal arithmetic and the RuleFlow Model version contract. Changes to rule
semantics should include tests for evaluation and traces. Do not introduce
undocumented behavior or deliberately weaken dependency/security checks.

Use synthetic data in examples and never commit credentials, personal data,
customer records or internal environment configuration. Report potential
vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

Contributions submitted for inclusion in this project are subject to the
Apache-2.0 [license](LICENSE), unless otherwise explicitly stated under the
license's contribution terms.
