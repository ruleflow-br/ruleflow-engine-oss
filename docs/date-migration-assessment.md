# Civil date dependency migration assessment

Status: historical design assessment, implemented in [v0.12.0](https://github.com/ruleflow-br/ruleflow-engine-oss/releases/tag/v0.12.0). The analysis below records the pre-release compatibility decision. See the validation outcome at the end.

## Verified compatibility boundary

The Rust API of the 0.11 engine exposes the Chrono type in
`Value::Date(chrono::NaiveDate)` and `From<chrono::NaiveDate> for Value`.
JSON has no native date type: an explicit typed date serializes as an ISO
string; deserializing that string currently returns a `Value::String`. The
date expression functions accept typed dates rather than implicitly
coercing strings. Changing that behavior is out of scope.

The WASM wrapper and Studio sources were inspected: both pinned
engine tag v0.9.0 at the time of the assessment and use the façade/model/JSON operations. No direct
construction or pattern matching of `Value::Date` with a Chrono type was
found in their inspected Rust sources. That assessment did not change the pins; consumer validation was performed separately during publication.

## Options

| Option | Rust source compatibility | Date range | Toolchain | Result |
| --- | --- | --- | --- | --- |
| Keep Chrono with `RuleFlowDate` alias | Exact type identity preserved | Unchanged | Existing declaration | Transitional; RUSTSEC-2026-0543 remains |
| Engine-owned wrapper backed by `time::Date` with `large-dates` | A versioned change for direct Chrono callers; keep wire/model semantics | Can cover full legacy range | Patched time >=0.3.47 requires at least Rust 1.88 | Recommended candidate after explicit approval |
| Jiff civil date | Requires versioned Rust API migration | Native year range is -9999..9999, narrower than legacy Chrono | Check resolved MSRV | Not a drop-in replacement for expanded years |

The transition in 0.11 adds the public name `RuleFlowDate` as a type alias,
not a replacement. It neither removes the advisory nor suppresses the
security gate. Existing source-level users of Chrono remain compatible.

## Approved 0.12 migration approach

Use a private representation wrapping a maintained
`time::Date` library with the large-dates feature and without clock/timezone
features. Expose a fallible constructor `from_ymd_opt(year, month, day)`,
component getters and signed whole-day difference. Keep the historic
valid year range -262143..=262142 (from the Chrono 0.4.45 source constants)
and the Chrono ISO formatting behavior for expanded and negative years.
Do not change the RuleFlow Model version or HTTP/WASM JSON contracts.

The minimum safe time version is 0.3.47 because earlier affected versions
have RUSTSEC-2026-0009. This raises the declared Rust minimum from 1.85 to
1.88; verify the full workspace with the proposed minimum. Do not modify
old Git tags, and do not update the Studio/WASM dependency pins in this
release without a separate verified change.

The package version would become 0.12.0, including matching workspace
path constraints and regenerated lockfile. Add regression tests for
leap/non-leap dates, signed day difference, comparisons, extended years,
the supported range, JSON string behavior and invalid calendar components;
test current consumers against the candidate before adoption.

Consumers that explicitly construct dates using Chrono can convert calendar
components at their boundary. This represents a deliberate Rust source/API
migration, not fully transparent source compatibility.

## References

- https://rustsec.org/advisories/RUSTSEC-2026-0543.html
- https://rustsec.org/advisories/RUSTSEC-2026-0009.html
- https://docs.rs/time/latest/time/struct.Date.html
- https://docs.rs/jiff/latest/jiff/civil/fn.date.html

## Publication outcome

- The public v0.12.0 release implements the engine-owned wrapper, preserves the documented civil-date and JSON behavior, and declares Rust 1.88 as its minimum.
- [Native and minimum-toolchain CI](https://github.com/ruleflow-br/ruleflow-engine-oss/actions/runs/51952122542) and [security gates](https://github.com/ruleflow-br/ruleflow-engine-oss/actions/runs/51952122480) passed on the release commit.
- The [public WASM bindings](https://github.com/ruleflow-br/ruleflow-wasm-oss) pin the release and passed [Node parity tests](https://github.com/ruleflow-br/ruleflow-wasm-oss/actions/runs/51952977432). The private Studio was also build-validated against the public release; that was not a full application test or public Studio release.
- The public Git tag is a clean source snapshot. The original repository and its older private tags were not modified.

For migration code and supported operations, see [the migration guide](date-migration.md).
