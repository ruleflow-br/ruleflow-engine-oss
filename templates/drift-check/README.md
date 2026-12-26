# Architecture drift-check template

This synthetic example models architecture drift classification and workflow compilation. The external connectors are illustrative; tests use only the local engine, without credentials, active services or cloud accounts.

## Decision: `drift-classification`

Each row represents a resource or object (in the former platform, assembled by the `drift.evaluate` connector).

| Field | Type | Meaning |
| --- | --- | --- |
| `kind` | string | resource type, e.g. `gcp.run.service`, `gcp.sql.instance`, `gcp.pubsub.topic`, `gcp.storage.bucket`, `github.repo` |
| `in_model` | boolean | a catalog object exists with this resource URN |
| `in_cloud` | boolean | the collector observed the resource |
| `model_technology` | string or null | declared technology (match if available, otherwise the first) |
| `observed_technology` | string or null | observed technology, e.g. Cloud SQL PostgreSQL or repository language |
| `has_active_deploy` | boolean or null | repository has a recorded deployment |
| `object_status` | string or null | catalog status, e.g. `live`, `future`, `deprecated` |

Rules use the `first` hit policy: `not_modeled` (medium), `phantom` (high; live objects), `technology_mismatch` (medium; case-insensitive comparison with both sides populated), `orphan_repo` (low), then `ok`. The output contains `rule`, `severity` and `alert`.

Classification rules belong in the model rather than in connector code. Adjust the model locally and run embedded regression cases to verify changes.

## Workflow: `drift-check`

```mermaid
flowchart LR
  intent["intent_fetch"] --> observe["observe (parallel)"]
  observe --> evaluate["evaluate"]
  evaluate --> alert["alert"]
  alert --> done["done"]
```

The parallel step contains GCP and GitHub observation branches. The alert step always runs; a real implementation could reconcile an existing alert even when no findings remain. The public engine only tests and compiles this model; external actions are logical names, not executable credentials or deployed services.

| Action | Illustrative connector type |
| --- | --- |
| `drift.intent` | `model_registry.model.get` |
| `drift.observe.gcp` | `gcp.assets.list` |
| `drift.observe.github` | `github.repos.list` |
| `drift.evaluate` | `drift.evaluate` |
| `drift.alert` | `github.issue.upsert` |

The evaluate step declares the decision ID. The former control plane resolved the versioned decision; that deployment integration is not part of this repository.

## Verify locally

From the engine repository root:

```sh
cargo test --locked -p ruleflow-engine --test drift_template
```

The tests validate the project, exercise embedded decisions and batch evaluation, verify workflow compilation, and check decision references. [View the model](project.json) and [test source](../../crates/ruleflow-engine/tests/drift_template.rs).
