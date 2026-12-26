# Architecture and design decisions

RuleFlow Engine v0.12.0 separates deterministic model evaluation from the environment that calls it. This page describes the public source, not a currently deployed SaaS.

## System boundaries

```mermaid
flowchart TB
    app["Rust application"] --> core["ruleflow-engine facade"]
    browser["Browser JavaScript"] --> wasm["WASM bindings (separate repository)"]
    wasm --> core
    client["HTTP client"] --> http["ruleflow-server (Axum)"]
    http --> core
    lambda["Lambda decision adapter"] --> core
    core --> decision["Decision evaluation / traces"]
    core --> workflow["Workflow interpreter / ASL compiler"]
    core --> validate["Model validation"]
    core --> diff["Semantic project diff"]
    decision --> expr["Expression parser and evaluator"]
    workflow --> decision
    validate --> expr
    expr --> value["Typed values and civil dates"]
    decision --> model["Versioned JSON model"]
    workflow --> model
    diff --> model
    model --> value
```

The diagram shows major responsibilities, not every Cargo dependency. The HTTP and Lambda adapters are built in this workspace; the WASM wrapper is maintained in [a separate public repository](https://github.com/ruleflow-br/ruleflow-wasm-oss). The engine libraries do not depend on the adapters.

## Core contracts

| Concern | Design | Trade-off |
| --- | --- | --- |
| Evaluation | Explicit model and input; no external I/O, random values or clock in the pure evaluator | External facts must be supplied by the caller |
| Numbers | Decimal-backed `Value` rather than binary floating-point arithmetic inside the engine | Fractional JSON literals are currently bounded by JSON decoding; do not claim end-to-end arbitrary precision |
| Expressions | Restricted grammar, parser, evaluator and fixed built-ins | No arbitrary user code, recursion, loops or external calls |
| Decision tables | First and unique hit policies, deterministic ordered evaluation | Other hit policies are not implemented |
| Explanation | Structured outputs and node-level reason codes | Trace collection consumes memory and adds output size |
| Dates | Engine-owned `RuleFlowDate` with private `time::Date` representation | A deliberate Rust source migration for direct Chrono callers; JSON contract unchanged |
| Governance | Stable-ID project diff and explicit model version | Reorders and positional rule IDs have documented limitations |

## Workflow semantics

Workflows are represented as versioned data, interpreted locally or compiled into Amazon States Language. The local interpreter evaluates decisions, uses synthetic task mocks for service and human steps, and models gateway/parallel behavior; it does not invoke external connectors, provision AWS resources or wait in real time. Compiled service references contain placeholders for infrastructure. A real deployment must bind them and supply its own access control.

Result merging preserves the original workflow state: decision outputs live under `decisions.<step>`, and service and parallel outputs under `tasks.<step>`. This intentionally supports chained decisions that consume previous results.

See [the workflow implementation](../crates/ruleflow-workflow/src/interpret.rs), [fixture](../fixtures/loan_workflow.json) and [local workflow tests](../crates/ruleflow-engine/tests/loan_workflow.rs). The [examples repository](https://github.com/ruleflow-br/ruleflow-examples-oss) provides two additional models whose decision cases and ASL compilation are verified locally.

## Verification and deployment boundaries

- [Release CI](https://github.com/ruleflow-br/ruleflow-engine-oss/actions/runs/51952122542): formatting, lint, locked native tests, Rust 1.88 checks, WASM build and local HTTP smoke test.
- [Release security](https://github.com/ruleflow-br/ruleflow-engine-oss/actions/runs/51952122480): Gitleaks, Trivy and cargo-deny.
- [WASM parity tests](https://github.com/ruleflow-br/ruleflow-wasm-oss/blob/main/tests/web.rs): actual WebAssembly execution in Node tests selected outputs, traces, model validation, embedded cases and expression syntax.
- [Date compatibility regression](https://github.com/ruleflow-br/ruleflow-engine-oss/blob/main/crates/ruleflow-engine/tests/date_compatibility.rs): explicit typed dates and wire-format invariants.

The HTTP server is intentionally thin and unauthenticated; bind it to loopback for demonstrations. The source and CI results do not establish production security, full target equivalence, a performance SLA or an AWS deployment guarantee. See [SECURITY.md](../SECURITY.md).

## Performance measurement

The [decision benchmark](../crates/ruleflow-engine/examples/decision_bench.rs) parses a synthetic decision once, warms up, runs 500,000 evaluations, and reports latency distribution and estimated single-core throughput. It excludes HTTP, model loading, network and persistence. Reproduce using:

```sh
cargo run --locked -p ruleflow-engine --example decision_bench --release
```

Record CPU, compiler version, release flags and commit when comparing measurements.
