# RuleFlow Engine

**A deterministic decision and workflow engine with a resumable interpreter, explainable execution traces and native/WebAssembly targets.**

[![CI](https://github.com/ruleflow-br/ruleflow-engine-oss/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/ruleflow-br/ruleflow-engine-oss/actions/workflows/ci.yml) [![Security](https://github.com/ruleflow-br/ruleflow-engine-oss/actions/workflows/security.yml/badge.svg?branch=main)](https://github.com/ruleflow-br/ruleflow-engine-oss/actions/workflows/security.yml) [![License](https://img.shields.io/badge/license-Apache--2.0-blue)](https://github.com/ruleflow-br/ruleflow-engine-oss/blob/main/LICENSE) [![Engine v0.12.2](https://img.shields.io/badge/engine-v0.12.2-blue)](https://github.com/ruleflow-br/ruleflow-engine-oss/commit/2bac338c8d8780033573b071882e7441cfde9ebf) [![Rust MSRV](https://img.shields.io/badge/Rust-1.88%2B-orange)](https://github.com/ruleflow-br/ruleflow-engine-oss/blob/main/Cargo.toml)

**[Try Workflow Studio](https://ruleflow-br.github.io/ruleflow-wasm-oss/workflow.html) · [Try the Decision Playground](https://ruleflow-br.github.io/ruleflow-wasm-oss/) · [Engineering portfolio walkthrough](https://github.com/ruleflow-br/.github/blob/main/PORTFOLIO.md)**

The public browser demo executes this Rust engine in WebAssembly. Edit decision rules, drag and connect workflow nodes, step through an actual execution with scoped breakpoints, inspect its timeline and before/after variable snapshots, and export ASL. No account, backend or AWS deployment is needed.

RuleFlow Engine separates business rules from application code. It evaluates
versioned JSON decision models, explains results with node-level traces,
validates models, simulates workflow logic, and compiles workflows to AWS Step
Functions definitions. The core evaluation library has no I/O, clock or
randomness, and can build for native and WebAssembly targets from the same
source. HTTP and AWS Lambda adapters live in separate crates.

RuleFlow Engine is a standalone open-source technical portfolio project,
licensed under Apache-2.0. The original hosted commercial service was discontinued.
The engine requires no hosted account, cloud credentials, or billable cloud services.
The original v0.12.0 tagged release remains available; the browser debugger uses
the validated v0.12.2 commit. License and publication status of other components
are independent. Development was human-led with AI-assisted
tooling, and the code is provided for independent review and reproducible testing.

## Live workflow observation and debugger

The backward-compatible 0.12.1 workspace adds `simulate_workflow_observed` and
`simulate_workflow_json_observed`. The observer runs synchronously inside the
real interpreter and receives `step_started` and `step_trace` events, including
unambiguous parallel scope paths and trace records emitted before an uncaught
error. The existing simulation APIs and final trace JSON remain compatible.
No asynchronous runtime, clock or network dependency is introduced.

The additive 0.12.2 debugger (`simulate_workflow_debug` /
`simulate_workflow_json_debug`) awaits caller-provided checkpoints and exposes
scope-local state snapshots. The interpreter suspends at a real checkpoint,
then resumes the same execution. Synchronous APIs use the same core without
requiring an executor. The debug-specific error type preserves the legacy
`WfSimError` variants.

The [observer regression](crates/ruleflow-engine/tests/workflow_events.rs) checks
trace parity and unambiguous parallel scope paths. The [debugger regression](crates/ruleflow-engine/tests/workflow_debug.rs)
polls a genuinely suspended Rust future, verifies that it does not emit extra
checkpoints while paused, resumes it, and compares the result to the legacy
simulation API. A second test cancels execution at a checkpoint.

In [Workflow Studio](https://ruleflow-br.github.io/ruleflow-wasm-oss/workflow.html), run the Order fulfillment example, pause before
`route`, and inspect the previous `classify` occurrence. Its decision outputs
include `route: EXPRESS`, `shipping_fee: 12` and `handling_days: 1`. Continue to
completion and inspect the 10 step / 20 event trace. The same demo offers three
additional editable synthetic projects and local task mocks.

## Highlights

- **Deterministic evaluation:** a dedicated lexer, parser and evaluator, Decimal-backed numbers, civil dates and node-level reason codes.
- **Model-driven workflows:** structural validation, embedded regression cases, semantic snapshot diffs, local interpretation and compilation to Amazon States Language (ASL).
- **Runtime observability:** synchronous observer events, awaited debugger checkpoints, scope-local before/after state and deterministic trace parity between normal and debug execution.
- **Cross-target reuse:** a small Rust façade shared by an Axum HTTP adapter, a Lambda decision adapter and a separate WebAssembly binding.
- **Reproducibility:** locked dependencies, native and Rust 1.88 CI, WASM compilation, a dependency policy and secret scanning.

[Architecture and engineering trade-offs](docs/architecture.md) · [Release v0.12.0](https://github.com/ruleflow-br/ruleflow-engine-oss/releases/tag/v0.12.0) · [Date migration](docs/date-migration.md)

## Quick start

Install Rust 1.88 or newer using [rustup](https://rustup.rs/), plus Git. The HTTP demo also
requires `curl` and `jq`. To reproduce the engine snapshot used by the interactive debugger, check out its exact validated commit.

```sh
git clone https://github.com/ruleflow-br/ruleflow-engine-oss.git
cd ruleflow-engine-oss
git checkout --detach 2bac338c8d8780033573b071882e7441cfde9ebf
cargo test --workspace --locked
```

Start the local engine HTTP adapter:

```sh
RULEFLOW_ENGINE_ADDR=127.0.0.1:8090 cargo run --locked -p ruleflow-server
```

In a second terminal, from the repository root, simulate the bundled synthetic
loan-eligibility decision:

```sh
jq -c '{decision: .decisions[0], inputs: {credit_score: 780, income: 80000, age: 40}}' \
  fixtures/loan_eligibility.json |
  curl --fail-with-body -sS http://127.0.0.1:8090/v1/simulate \
    -H 'Content-Type: application/json' --data-binary @- |
  jq .
```

The fixture expects outputs equivalent to:

```json
{"risk_tier":"LOW","approved":true,"credit_limit":24000}
```

The response also includes the decision trace (e.g. `RULE_MATCH:r1`). This model
is a synthetic example for demonstrating the engine, not a production lending
policy. No external API or AWS account is required.

> The HTTP adapter is an internal/local service, not an authenticated public API.
> Bind to loopback for local experiments and use an independently secured
> gateway, resource limits and access controls for any network deployment.
> See [SECURITY.md](SECURITY.md).

## Workspace layout

```
crates/
├── ruleflow-value     # dynamic Value type (Decimal-backed numbers, never f64)
├── ruleflow-model     # serde types — the canonical RuleFlow Model v0 JSON
├── ruleflow-expr      # expression language: lexer, parser, evaluator, cell conditions
├── ruleflow-decision  # decision evaluation + node-level trace with reason codes
├── ruleflow-workflow  # workflow interpreter + AWS Step Functions (ASL) compiler
├── ruleflow-validate  # structural + expression validation (coded errors + JSON pointers)
├── ruleflow-diff      # semantic diff between two project/release snapshots (Governance)
├── ruleflow-engine    # stable public façade (the only crate WASM/backend consume)
├── ruleflow-server    # HTTP service over the façade (axum) — what the Go control plane calls
└── ruleflow-lambda-decision  # runtime decision_task entry point: an AWS Lambda that links the engine (RFC 0005)
fixtures/
└── loan_eligibility.json   # cross-target parity corpus
```

The library dependencies are acyclic: the value crate is the shared base;
model and expression crates depend on value; decision depends on value, model
and expression; workflow depends on value, model and decision; validation
composes model, expression and workflow; diff depends on model. The engine
façade re-exports the library APIs used by the server and Lambda adapters.

## Supported model features

- **Decision model**: `input`, `decision_table`, `expression`, `switch`, `output` nodes.
- **Hit policies**: `first` and `unique` (multiple matches under `unique` is an error).
- **Cell conditions**: `-` (wildcard), comparisons (`>= 18`), ranges (`[18..65]`,
  `(0..100]`), membership (`in [...]`), equality.
- **Expression language**: arithmetic, comparison, boolean (short-circuit `and`/`or`),
  paths (`a.b`, `arr[0]`), and a fixed safe-function library
  (`min, max, abs, round, floor, ceil, len, contains, startsWith, lower, upper,
  coalesce, if, dateDiffDays, isBefore, isAfter`). No user functions, loops,
  recursion or IO.
- **Tracing**: every node records a reason code (`RULE_MATCH:r1`, `NO_MATCH`,
  `SWITCH:default`, `EVAL_OK`, ...) for explainability/audit.
- **Validation**: coded errors with JSON pointers into the project document.
- **Workflow model + compiler**: `service_task`, `human_task`, `decision_task`,
  `wait`, `gateway`, `parallel`, `end` steps, compiled to an AWS Step Functions
  (ASL) definition. Tasks support **retry/catch** (→ ASL `Retry`/`Catch`);
  `parallel` compiles recursively to an ASL `Parallel` of sub-machines. Gateways
  use structured `variable <op> value` branches (→ ASL Choice); ARNs are emitted
  as `${...}` placeholders for the infra layer. Each task emits a **`ResultPath`**
  so results accumulate in state instead of replacing it — decisions land under
  `$.decisions.<step>`, service/human tasks under `$.tasks.<step>` (result-merge), which is what makes decision→decision chains work. Deferred:
  `map`, events/timers beyond `wait`, workflow-level error handlers, and
  free-expression gateways.
- **Runtime decision entry point** (`ruleflow-lambda-decision`): the in-process
  Lambda Step Functions invokes for each `decision_task`. Pure
  `(decision_model, input) → outputs`; the decision model is inlined from the
  immutable release at deploy time in the original platform. The infrastructure is not part of this public release.

## Develop

```sh
cargo test --workspace --locked      # unit + fixture integration tests
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo fmt --all -- --check
rustup target add wasm32-unknown-unknown
cargo build --locked -p ruleflow-engine --target wasm32-unknown-unknown

# Reproducible decision microbenchmark (timing depends on hardware/toolchain)
cargo run --locked -p ruleflow-engine --example decision_bench --release
# Dependency policy checks (install cargo-deny separately)
cargo deny check
```

## Use as a Rust library

Pin the public engine snapshot in your Cargo project. The workspace is not published to crates.io:

```toml
[dependencies]
ruleflow-engine = { git = "https://github.com/ruleflow-br/ruleflow-engine-oss.git", rev = "2bac338c8d8780033573b071882e7441cfde9ebf", version = "0.12.2" }
```

The façade exposes typed and JSON-oriented entry points:

```rust
use ruleflow_engine::{
    validate_project, simulate, run_decision_tests, compile_to_asl,
    simulate_workflow, simulate_workflow_with_mocks, diff_projects,
    simulate_workflow_observed, simulate_workflow_debug, WorkflowDebugEvent,
};
```

For JSON-oriented consumers, see `validate_project_json`, `simulate_decision_json`,
`simulate_decision_batch_json`, `run_decision_tests_json`,
`simulate_workflow_json`, `simulate_workflow_json_observed`,
`simulate_workflow_json_debug`, `compile_workflow_json` and `diff_projects_json`
in the [façade source](crates/ruleflow-engine/src/lib.rs). The synchronous observer
receives real interpreter events; the asynchronous debug callback can await a
checkpoint before execution continues, receiving a scope-local state snapshot.
The [WASM binding](https://github.com/ruleflow-br/ruleflow-wasm-oss/blob/main/src/lib.rs) exposes observed execution and
Promise-backed debugging to JavaScript; the standalone HTTP adapter exposes its
own endpoint contract below, not additional debugger endpoints.

Generate local API documentation with `cargo doc --workspace --no-deps --locked`.

## HTTP service (`ruleflow-server`)

The Axum HTTP adapter exposes the engine façade. Start it locally using
`RULEFLOW_ENGINE_ADDR=127.0.0.1:8090 cargo run --locked -p ruleflow-server`,
or build the image using the root `Dockerfile`. It does not provide tenant
authentication or authorization on its own.

| Endpoint | Body | Returns |
|---|---|---|
| `GET /healthz` | — | `ok` |
| `POST /v1/validate` | project JSON | `ValidationReport` |
| `POST /v1/simulate` | `{decision, inputs}` | `TraceResult` |
| `POST /v1/simulate-batch` | `{decision, inputs: [...], trace?}` (max 5000 inputs) | `{results: [TraceResult \| {error}]}`, in input order |
| `POST /v1/decision-tests` | decision JSON | `TestReport` |
| `POST /v1/compile-workflow` | workflow JSON | ASL state machine |
| `POST /v1/diff` | `{from, to}` project JSONs | `ProjectDiff` (add/remove/change) |

## Release validation and limitations

The v0.12.2 engine snapshot passed [stable and minimum Rust 1.88 CI](https://github.com/ruleflow-br/ruleflow-engine-oss/actions/runs/51965267714) and [security checks](https://github.com/ruleflow-br/ruleflow-engine-oss/actions/runs/51965267706). The [WASM build and parity suite](https://github.com/ruleflow-br/ruleflow-wasm-oss/actions/runs/51966055936) and [Chromium regression/Pages deployment](https://github.com/ruleflow-br/ruleflow-wasm-oss/actions/runs/51966055974) verify the same pinned engine, including live observation, real step suspension/resume, root and nested breakpoints, before/after snapshots, trace parity, and synthetic workflow examples. The first tagged v0.12.0 release has separate [release evidence](https://github.com/ruleflow-br/ruleflow-engine-oss/releases/tag/v0.12.0). Badges track current `main`.

Workspace package version `0.12.2`, model version `0.1.0`. The original tag remains immutable. The engine still declares a Rust 1.88 minimum and `publish = false`.

Local workflow simulation executes deterministic mocks rather than real service or human tasks; waits are instantaneous, parallel branches are interpreted deterministically, and retry/deadline policies are compiler features (not elapsed retries/deadlines in the interpreter). Gateway comparisons use top-level fields. ASL is a compilation target, not an AWS deployment.

Known limitations: fractional decimal **literals** on
the JSON wire are float-bounded (internal arithmetic stays exact); `simulate`
re-parses expressions per call (caching is a later optimisation). `ruleflow-diff`
matches entities by stable `id`; a reordered (but otherwise unchanged) project is
not reported as a change, and decision-table rule moves driven by positional
`r{index}` ids may read as add/remove rather than a move.

## Related projects

- [RuleFlow WASM](https://github.com/ruleflow-br/ruleflow-wasm-oss) — browser bindings, [visual Workflow Studio](https://ruleflow-br.github.io/ruleflow-wasm-oss/workflow.html), step-by-step debugger, timeline and variable inspector, plus Node/Chromium tests.
- [RuleFlow Examples](https://github.com/ruleflow-br/ruleflow-examples-oss) — local, synthetic decision and workflow models.
- [RuleFlow Integrations](https://github.com/ruleflow-br/integrations) — local HTTP example and historical API contracts.

[Organization overview](https://github.com/ruleflow-br).

## Contributing and license

See [CONTRIBUTING.md](CONTRIBUTING.md) for development and review guidelines and
[SECURITY.md](SECURITY.md) for responsible disclosure.

Licensed under the [Apache License, Version 2.0](LICENSE). See [NOTICE](NOTICE).
The source is available from this repository; the workspace currently retains
`publish = false` (no crates.io publication). Model version and workspace
package version are separate. The engine is pre-1.0 and APIs may evolve.

The 0.12 workspace declares Rust 1.88 as its minimum. See the
[date migration guide](docs/date-migration.md) for the versioned Rust API change.
