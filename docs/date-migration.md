# RuleFlow Engine 0.12.0 — Rust date migration

RuleFlow previously exposed `chrono::NaiveDate` in `Value::Date`.
Chrono is unmaintained (RUSTSEC-2026-0543). The engine now owns its
`RuleFlowDate` abstraction, with a private representation backed by
`time::Date`. No Chrono dependency or date-library type is exposed.

```rust
use ruleflow_engine::{RuleFlowDate, Value};

let date = RuleFlowDate::from_ymd_opt(2024, 2, 29).unwrap();
let value = Value::Date(date);
assert_eq!(value, Value::from(date));
```

The fallible constructor, component getters and `signed_days_since`
provide the date operations used by the engine. The previous supported
year range, Gregorian calendar behavior, signed day differences, and
ISO rendering (including negative and expanded years) are retained.
A typed date still serializes to a JSON string, and JSON string input
is not implicitly converted to a date.

Callers using Chrono elsewhere can convert calendar components at the
application boundary:

```rust,ignore
use chrono::Datelike;
use ruleflow_engine::{RuleFlowDate, Value};

let migrated = RuleFlowDate::from_ymd_opt(
    legacy_date.year(),
    legacy_date.month(),
    legacy_date.day(),
).ok_or("invalid RuleFlow date")?;
let value = Value::Date(migrated);
```

A caller explicitly supplying a Chrono value or invoking Chrono-specific
methods on a matched `Value::Date` must adapt. This is an intentional
Rust source-level change in 0.12.0, not a change to the RuleFlow Model v0
or HTTP/WASM JSON contract. Existing Git tags remain unchanged.

The patched time crate requires Rust 1.88 or later. All workspace crates
declare that minimum; build with the audited lockfile. Consumers should
test their own targets and toolchain before updating engine pins.
