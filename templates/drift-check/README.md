# Template `drift-check` (RFC 0012 / ADR 0016)

Exemplo técnico de um workflow de drift de arquitetura. Os conectores externos são ilustrativos; os testes deste repositório usam apenas o engine local, sem contas, credenciais ou serviços ativos.

## Decisão `drift-classification`

Uma linha de fato por recurso/objeto (montada pelo conector `drift.evaluate`):

| Campo | Tipo | Origem |
|---|---|---|
| `kind` | string | tipo do recurso (`gcp.run.service`, `gcp.sql.instance`, `gcp.pubsub.topic`, `gcp.storage.bucket`, `github.repo`) |
| `in_model` | bool | existe objeto do catálogo de arquitetura com esse URN |
| `in_cloud` | bool | o coletor viu o recurso |
| `model_technology` | string \| null | tecnologia do objeto (a que bate com a observada, senão a primeira) |
| `observed_technology` | string \| null | tecnologia observada (ex.: `Cloud SQL PostgreSQL`, linguagem do repo) |
| `has_active_deploy` | bool \| null | só repos: o GitHub registra algum deployment |
| `object_status` | string \| null | status do objeto no catálogo de arquitetura (`live`, `future`, `deprecated`, …) |

Regras (hit policy `first`): `not_modeled` (medium) → `phantom` (high, só objetos
`live`) → `technology_mismatch` (medium, case-insensitive, só com os dois lados
preenchidos) → `orphan_repo` (low) → `ok`. Saída `{rule, severity, alert}`.

O tenant pode fazer fork no Studio (silenciar `orphan_repo`, subir `not_modeled`
para `high` em produção) e promover pelo fluxo normal de release. Toda regra mora
aqui, não no conector (ADR 0003).

## Workflow `drift-check`

`intent_fetch` → paralelo (`observe_gcp`, `observe_github`) → `evaluate` →
`alert` → fim. O `alert` roda sempre: sem findings, ele fecha as issues do drift
que foi corrigido.

Historicamente, o mesmo fluxo foi executado localmente por um adaptador externo (`drift-local`); este repositório contém somente o engine e o modelo de exemplo.

O passo `evaluate` declara `"decision": "drift-classification"`: no deploy, o
control-plane embute o modelo **da release** na mensagem do conector. Um fork da
decisão promovido no Studio passa a valer na próxima execução, sem mexer na
config do conector.

As *actions* são nomes lógicos; o tenant liga cada uma a um tipo de conector
(`PUT /api/connectors`):

| Action | Tipo de conector |
|---|---|
| `drift.intent` | `model_registry.model.get` |
| `drift.observe.gcp` | `gcp.assets.list` |
| `drift.observe.github` | `github.repos.list` |
| `drift.evaluate` | `drift.evaluate` |
| `drift.alert` | `github.issue.upsert` |

`cargo test -p ruleflow-engine --test drift_template` valida o projeto, roda os
testes da decisão, avalia em lote e compila o workflow.
