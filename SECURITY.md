# Security policy

RuleFlow Engine is a pre-1.0 project; this policy does not promise a support SLA
or a fixed backport window.

## Reporting a vulnerability

When GitHub private vulnerability reporting is enabled, use the repository
Security tab → Advisories → Report a vulnerability. If private reporting is
not available, open a public issue asking maintainers for a private contact
without including any vulnerability details or sensitive material.

Include the affected revision/version, a minimal synthetic reproduction,
impact and suggested mitigation, if known. Do not publish credentials,
customer data, exploit details or production configuration in public issues.
Coordinate public disclosure with maintainers.

## Deployment boundary

The pure evaluation crates are separate from the HTTP and Lambda adapters.
The HTTP adapter does not implement authentication, authorization or tenant
isolation by itself. For local use, bind it to loopback. For any deployment,
use independently configured access controls, request limits, isolation,
monitoring and TLS; evaluate resource consumption with your actual workload.

The project uses CI for formatting, linting, tests, WebAssembly compilation,
secret scanning and dependency checks. Automated checks do not replace
security review or deployment-specific threat modeling.
