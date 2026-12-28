# rc admin

## Purpose

The `rc admin` operation manages the RustFS Admin API, including scanner and storage diagnostics, bounded realtime metrics, KMS inspection and key lifecycle management, cluster information, healing, pools, expansion, decommissioning, rebalance workflows, IAM users, policies, groups, service accounts, per-bucket on-demand migration, site replication, and service control.

`rc admin` does not implement the MinIO Admin API. MinIO aliases remain available to S3 data commands, but MinIO administrative operations require a MinIO-compatible admin client.

## Syntax

```bash
rc [GLOBAL OPTIONS] admin <COMMAND>
rc admin capabilities <ALIAS> [--api-version v5]
rc admin operation <ALIAS> <NAME>
rc admin account info <ALIAS>
rc admin account passwd <ALIAS> [--current-password-from-env NAME|--current-password-file PATH] [--new-password-from-env NAME|--new-password-file PATH]
rc admin account mfa status <ALIAS>
rc admin account mfa enroll <ALIAS> [--no-qr]
rc admin account mfa activate <ALIAS> [--code CODE|--code-from-env NAME] [--output-file PATH]
rc admin account mfa disable <ALIAS> [--code CODE|--code-from-env NAME] [--password-from-env NAME|--password-file PATH]
rc admin account mfa recovery-codes <ALIAS> [--code CODE|--code-from-env NAME] [--output-file PATH]
rc admin diagnostics <health|cluster|extensions> <ALIAS>
rc admin info <cluster|server|disk|storage> <ALIAS> [OPTIONS]
rc admin scanner status <ALIAS>
rc admin scanner reset cycle <ALIAS> --yes
rc admin heal mrf <status|list|get|refresh|recheck|accept-risk> <ALIAS> [OPTIONS]
rc admin integrity <readiness|inventory|audit|migrate|job|resume|pause|cancel> <ALIAS> [OPTIONS]
rc admin idp openid list <ALIAS>
rc admin idp openid get <ALIAS> <PROVIDER_ID>
rc admin idp openid validate <ALIAS> <PROVIDER_ID> --config-url URL --client-id ID
rc admin idp openid set <ALIAS> <PROVIDER_ID> [OPTIONS]
rc admin idp openid update <ALIAS> <PROVIDER_ID> [OPTIONS]
rc admin idp openid <enable|disable> <ALIAS> <PROVIDER_ID> [--dry-run]
rc admin metrics <ALIAS> [OPTIONS]
rc admin kms status <ALIAS>
rc admin kms configure <ALIAS> <--config-file PATH|--stdin>
rc admin kms reconfigure <ALIAS> <--config-file PATH|--stdin>
rc admin kms start <ALIAS>
rc admin kms restart <ALIAS> --yes
rc admin kms stop <ALIAS> --yes
rc admin kms roundtrip <ALIAS> <BUCKET> [--key-id KEY_ID] --yes
rc admin kms key list <ALIAS> [--limit N] [--marker TOKEN]
rc admin kms key status <ALIAS> [KEY_ID]
rc admin kms key create <ALIAS> [--name NAME] [--description TEXT] [--tag KEY=VALUE]...
rc admin kms key delete <ALIAS> <KEY_ID> [--pending-window-days 7..30] --yes
rc admin kms key delete <ALIAS> <KEY_ID> --immediate --yes --confirm-immediate
rc admin kms key cancel-deletion <ALIAS> <KEY_ID>
rc admin kms reload <ALIAS>
rc admin kms clear-cache <ALIAS>
rc admin kms key status <ALIAS> [KEY_ID] --impact
rc admin kms key delete <ALIAS> <KEY_ID> --immediate --yes --confirm-key-id <KEY_ID>
rc admin kms key <rotate|enable|disable> <ALIAS> <KEY_ID>
rc admin kms key set-description <ALIAS> <KEY_ID> [<DESCRIPTION>|--description TEXT|--clear]
rc admin kms key tag <ALIAS> <KEY_ID> [--tag KEY=VALUE]... [KEY=VALUE]...
rc admin kms key untag <ALIAS> <KEY_ID> [--tag-key KEY]... [KEY]...
rc admin kms backup status <ALIAS> [--artifact]
rc admin kms backup create <ALIAS> [--backup-id BACKUP_ID] [--artifact | --request-id UUID]
rc admin kms restore <ALIAS> <BUNDLE> [--local] [--observed-generation N] [--dry-run]
rc admin kms restore <ALIAS> <BUNDLE> [--local] [--observed-generation N] [--execute] --confirm-backup-id <BACKUP_ID> --confirm-conflict-policy restore-into-empty-target [--request-id UUID [--plan-id PLAN_ID]]
rc admin kms restore abort <ALIAS> [--operation <OPERATION> | --request-id UUID] --confirm-target-key-dir <PATH>
rc admin kms rekey start <ALIAS> [--bucket BUCKET]... [--prefix PREFIX]
rc admin kms rekey <status|cancel> <ALIAS>
rc admin heal <status|start|stop> <ALIAS> [OPTIONS]
rc admin pool <list|status> <ALIAS> [POOL] [OPTIONS]
rc admin expand <start|status|stop> <ALIAS>
rc admin decommission <start|cancel|clear> <ALIAS> <POOL> [OPTIONS]
rc admin decommission status <ALIAS> [POOL] [OPTIONS]
rc admin rebalance <start|status|stop> <ALIAS>
rc admin user <ls|add|info|rm|enable|disable> ...
rc admin user passwd <ALIAS> <ACCESS_KEY> [--password-from-env NAME|--password-file PATH]
rc admin user mfa status <ALIAS> <ACCESS_KEY>
rc admin user mfa reset <ALIAS> <ACCESS_KEY> [--yes]
rc admin policy <ls|create|info|rm|attach|detach|entities> ...
rc admin policy detach <ALIAS> <POLICY>... (--user USER | --group GROUP)
rc admin policy entities <ALIAS> [--user USER]... [--group GROUP]... [--policy POLICY]...
rc admin access-key info <ALIAS> <ACCESS_KEY>
rc admin access-key ls <ALIAS> [--provider builtin|ldap|openid]... [--user USER]... [--all] [OPTIONS]
rc admin group <ls|add|info|rm|enable|disable|add-members|rm-members> ...
rc admin service-account <ls|create|info|rm> ...
rc admin service <restart|stop|freeze|unfreeze> <ALIAS> [--node <NAME> --etag <ETAG> --reason <TEXT> [--request-id <UUID>]]
rc admin diagnostics client-devnull <ALIAS> [--size <SIZE>] [--timeout <DURATION>] [--concurrency <N>] --yes
rc admin config <get|set|delete|help|history|restore|export|import> ...
rc admin config module-switch <get|set> ...
rc admin bucket-metadata <export|import> <ALIAS> ...
rc admin bucket migration set <ALIAS>/<BUCKET> --provider <s3|aws|minio|rustfs|r2|gcs> [--endpoint URL] --region <R> --source-bucket <B> [OPTIONS] [--dry-run]
rc admin bucket migration <get|rm|status> <ALIAS>/<BUCKET> [--watch [--interval SECONDS]]
rc admin bucket migration backfill start <ALIAS>/<BUCKET> [--prefix P] [--skip-existing always|etag_or_size] [--dry-run]
rc admin bucket migration backfill <cancel|status> <ALIAS>/<BUCKET> [--watch [--interval SECONDS]]
rc admin replicate add <ALIAS> <ALIAS> [<ALIAS>...]
rc admin replicate <info|status> <ALIAS> [OPTIONS]
rc admin replicate edit <ALIAS> --site <DEPLOYMENT_ID|NAME> [EDIT OPTIONS] --yes
rc admin replicate resync start <ALIAS> --site <DEPLOYMENT_ID|NAME> --yes
rc admin replicate resync status <ALIAS> --site <RESYNC_NAME>
rc admin replicate resync cancel <ALIAS> --site <RESYNC_NAME> --yes
rc admin replicate remove <ALIAS> <--all|--site <NAME>>
```

## Commands

| Command | Description |
| --- | --- |
| `capabilities` | List Admin API v5 methods, views, and features on the management endpoint. |
| `operation` | Inspect a named v5 operation without resubmitting the original request. |
| `account` | Inspect and manage the identity the alias authenticates as: password and two-factor authentication. |
| `diagnostics` | Read bounded authenticated snapshots or run explicitly confirmed bounded probes. |
| `info` | Display cluster, server, or disk information. |
| `scanner` | Inspect scanner health, freshness, and cycle state. |
| `metrics` | Query bounded realtime metrics as normalized JSON Lines or raw server records. |
| `kms` | Inspect KMS state and manage safe native key lifecycle operations. |
| `idp openid` | Inspect, validate, and safely mutate effective OIDC providers. |
| `heal` | Start, stop, or inspect healing operations. |
| `integrity` | Select and audit objects, query durable results, or create a qualified protected copy with a recovery receipt. |
| `pool` | List pools and inspect pool status. |
| `expand` | Manage post-expansion data rebalancing. Alias: `scale`. |
| `decommission` | Manage server pool decommissioning. Alias: `decom`. |
| `rebalance` | Manage post-expansion rebalancing. |
| `user` | Manage IAM users, including password resets and break-glass two-factor clearing. |
| `policy` | Manage IAM policies and attachments. |
| `access-key` | Inspect individual or bounded pages of secret-free access-key metadata. |
| `group` | Manage IAM groups and group membership. |
| `service-account` | Manage service accounts. |
| `iam` | Export or import bounded, versioned IAM archives. |
| `service` | Control the server process: restart, stop, freeze, unfreeze. |
| `config` | Inspect, plan, export, and mutate RustFS server configuration. |
| `bucket-metadata` | Export or import validated per-bucket configuration archives. |
| `bucket migration` | Configure, inspect, and backfill On-Demand Migration from an external S3-compatible source bucket. |
| `replicate` | Manage site replication across clusters. |

## Account and Two-Factor Workflow

`rc admin account` acts on the identity the alias authenticates as. It never
takes a target access key, so it cannot modify another account; managing someone
else's credentials is `rc admin user passwd` and `rc admin user mfa`.

```
rc admin account info <alias>
rc admin account passwd <alias> [secret sources]
rc admin account mfa status <alias>
rc admin account mfa enroll <alias> [--no-qr]
rc admin account mfa activate <alias> [--code CODE | --code-from-env NAME] [--output-file PATH]
rc admin account mfa disable <alias> [--code ...] [password sources]
rc admin account mfa recovery-codes <alias> [--code ...] [--output-file PATH]

rc admin user passwd <alias> <access-key> [password sources]
rc admin user mfa status <alias> <access-key>
rc admin user mfa reset <alias> <access-key> [--yes]
```

### Two-factor authentication does not gate `rc`

`rc` signs every request with the alias access key. That path is deliberately not
gated by two-factor authentication: gating it would break every script the moment
a human enabled the second factor on their own account, and it would add no
protection, because whoever holds the secret key already has full access without
presenting a code. The second factor guards session minting — the interactive
console login (`AssumeRole`) — which `rc` does not use.

Enabling two-factor authentication therefore never breaks an existing alias or
automation. Scripts that do call `AssumeRole` can pass the factor through STS's
own `SerialNumber` and `TokenCode` parameters.

### Secret and code sources

No command accepts a password on the command line, where it would be captured by
shell history and visible in `ps`. Each password is read from one of:

- `--*-from-env NAME` — a named environment variable.
- `--*-file PATH` — the first line of a file, up to 4096 bytes. A longer file is
  reported rather than truncated, so a secret can never be silently shortened
  into a password nobody knows. The file may be a symlink and may be group- or
  world-readable, because a Kubernetes projected secret is both.
- an interactive prompt with echo off, offered only when stdin is a terminal and
  the output is human-readable.

The SSE-C key file (`--sse-c-key-file` on the data commands) is stricter: it must
be a regular file of exactly 32 bytes with no group or other permission. That key
is long-lived encryption material an operator places directly, where a symlink or
a readable mode is worth refusing; an account password is neither.

Verification codes additionally accept `--code CODE` because a TOTP code is
valid for at most 90 seconds. `--code` and `--code-from-env` are mutually
exclusive.

In `--json` mode, or when stdin is not a terminal, a command that would need to
prompt exits with `USAGE_ERROR` naming the flag to pass instead. No command
blocks waiting for input it cannot receive.

### QR rendering

The server renders the QR code; `rc` prints the Unicode block art it returns.
There is no QR encoder in the CLI, and the console shows the same symbol from
the same source. `--no-qr` prints only the setup key and the `otpauth://` URI,
and the QR is skipped automatically when the terminal is narrower than 33
columns, since a wrapped symbol cannot be scanned.

`--json` output omits the QR entirely — both the SVG and the block art — and
carries `secret_base32` and `otpauth_uri` instead.

### Recovery codes

Recovery codes are returned in plaintext exactly once, by `mfa activate` and
`mfa recovery-codes`; the server stores only their hashes and cannot show them
again. `--output-file PATH` writes them with mode `0600` and refuses to
overwrite an existing file, because that file may hold the only copy of a
previous set. The path is checked before the request is sent: by the time the
write runs the server has already rotated, so refusing then would destroy the
only copy of the new set as well. If the write fails anyway — a mistyped
directory, a full disk — the codes are printed instead of dropped, and the
command still exits non-zero to say the file was not written. In `--json` mode
they go to stdout and the error to stderr, so a script gets both. Without
`--output-file` they are printed to stdout.

Each code works once. Generating a new set invalidates the previous one.

### Break-glass reset

`rc admin user mfa reset` clears another identity's second factor, for a user who
lost both their authenticator and their recovery codes. It names the target and
asks for confirmation; `--yes` is required in `--json` mode or when stdin is not
a terminal. The account is left protected by its password alone until the user
enrols again.

### Exit codes

Every other workflow in this reference states how its failures are classified, so
these do too. The account and two-factor commands map the server's answer onto
the standard codes:

| Condition | Code |
|---|---|
| Wrong verification code or recovery code | authentication (4) |
| Wrong account password on `mfa disable` | authentication (4) |
| Wrong current password on `account passwd` | general (1) |
| Locked out after repeated wrong codes | network (3) |
| At-rest protection not configured on the server | unsupported (7) |
| Route absent, on a server predating these endpoints | not found (5) |
| Recovery-code output path already occupied | conflict (6) |
| Missing, conflicting, or unprompted flags | usage (2) |
| Already enabled, not enabled, or no pending enrollment | general (1) |

The two password rows differ because the server answers them differently.
`mfa disable` refuses a wrong password with `AccessDenied`, which is the
authentication class. `account passwd` answers `InvalidRequest` instead, and
deliberately with the same message its new-password validation uses, so that a
caller cannot tell "wrong current password" from "new password rejected" by
probing. That lands in general (1). A script that reads 4 as "bad credentials"
will not see it for a password change.

The lockout deserves a note, because network (3) usually means "retry". It is
retryable here too, but only after the delay the server reports — the code comes
from `SlowDown`, which is the S3 vocabulary's closest analogue to a rate limit.
A script that retries immediately will simply be refused again.

A failed `--output-file` write is the one case where a non-zero exit does not mean
nothing happened: the server has already issued the set, so the codes are printed
and the exit code reports only that the file was not written.

### Root identities

A root identity provisioned from `RUSTFS_ACCESS_KEY` cannot have its password or
username changed at runtime: the value is fixed for the life of the process and
also derives the internode RPC secret. `rc admin account info` reports
`credentials_source: env` and `password_mutable: false` for such an identity, and
the mutation commands fail with a message naming the environment variable. Use a
built-in IAM user with the `consoleAdmin` policy for day-to-day administration.

## IAM archive migration

`rc admin iam` round-trips RustFS users, groups, policies, mappings, and supported
service-account metadata through the native RustFS IAM archive routes.

```bash
rc admin iam export source --file source-iam.zip
rc admin iam import target --file source-iam.zip --dry-run
rc admin iam import target --file source-iam.zip --conflict overwrite --yes
```

Exports are normalized to version 1 with deterministic JSON key and ZIP entry
ordering. The output is created atomically with owner-only permissions and an
existing path is never overwritten. Archives contain IAM credentials required
for a round trip, so export to protected storage; archive bytes and server error
bodies are never printed.

Imports accept `--file -` for stdin. Files must be regular, non-symlink files
with no group or other permissions on Unix, and compressed plus expanded input
is bounded to 10 MiB. Every import performs local format validation and a
destination conflict preflight. The default `--conflict fail` stops before
mutation; `--conflict overwrite` must be selected explicitly when replacement
is intended. `--dry-run` validates and reports counts without calling the import
route, while a real import additionally requires `--yes`.

An export starts an `iamExports` operation and downloads its artifact. A real import uploads the archive, validates it through `iamImports` and applies the returned plan only after validation succeeds. A disconnect can leave the outcome unknown. Inspect destination IAM state before retrying. Structured output uses the v3 `admin_iam_archive` family and reports entity counts only. It never includes credentials, archive contents, or server-provided failure text.

## Examples

Show cluster information:

```bash
rc admin info cluster local
```

Read detailed authenticated health observations:

```bash
rc admin diagnostics health local
```

Read the cluster snapshot and extension catalog:

```bash
rc admin diagnostics cluster local
rc admin diagnostics extensions local
```

Inspect scanner health and storage topology:

```bash
rc admin scanner status local
rc admin info storage local
rc admin info storage local --metrics
```

Collect two scanner and disk metric snapshots:

```bash
rc --json admin metrics local --scope scanner,disk --samples 2 --interval 3s --by-host --by-disk
```

Inspect KMS state and manage a key lifecycle:

```bash
rc admin kms status local
rc admin kms key list local --limit 100
rc admin kms key status local
rc admin kms configure local --config-file /secure/kms.json
rc admin kms start local
rc admin kms key create local --name archive --description "Archive key" --tag environment=prod
rc admin kms key delete local <KEY_ID> --pending-window-days 7 --yes
rc admin kms key cancel-deletion local <KEY_ID>
```

Start a deep heal for a prefix:

```bash
rc admin heal start local --bucket logs --prefix 2026/ --scan-mode deep
```

Check global background heal status:

```bash
rc admin heal status local
```

Start and inspect a root recursive manual heal:

```bash
rc admin heal start local
rc admin heal status local --client-token <TOKEN_FROM_START>
rc admin heal stop local --client-token <TOKEN_FROM_START>
```

Check a manual bucket heal task using the client token returned by `start`:

```bash
rc admin heal status local --bucket logs --prefix 2026/ --client-token <TOKEN_FROM_START>
```

Stop a manual bucket heal task:

```bash
rc admin heal stop local --bucket logs --client-token <TOKEN_FROM_START>
```

Start decommissioning a pool:

```bash
rc admin decommission start local '/data/pool1/disk{1...4}'
```

Check decommissioning status for all pools:

```bash
rc admin decommission status local
```

Check, cancel, or clear decommissioning by pool ID:

```bash
rc admin decommission status local 1 --by-id
rc admin decommission cancel local 1 --by-id
rc admin decommission clear local 1 --by-id
```

Start and inspect post-expansion rebalancing:

```bash
rc admin rebalance start local
rc admin rebalance status local
rc admin rebalance stop local
```

Create a user and attach a policy:

```bash
rc admin user add local analyst STRONG_PASSWORD
rc admin policy attach local readonly --user analyst

# Detach several policies from exactly one user.
rc admin policy detach local readonly diagnostics --user analyst

# A comma-separated policy list is accepted too.
rc admin policy detach local readonly,diagnostics --group operations
```

Inspect policy-to-entity mappings:

```bash
# List every policy with its directly attached users and groups.
rc admin policy entities local

# Inspect direct policy bindings for selected users and groups.
rc admin policy entities local --user analyst --group operations

# Find the users and groups attached to selected policies.
rc --json admin policy entities local --policy readonly --policy diagnostics
```

Create a service account with a policy file:

```bash
rc admin service-account create local SA_ACCESS_KEY SA_SECRET_KEY --policy ./policy.json
rc admin service-account create local SA_ACCESS_KEY SA_SECRET_KEY --user test-user
```

`--user` on create sets the v5 `parent` field to `users/<USER>` so an owner alias can parent the key to another IAM user. Omit it to keep the existing parent-is-the-caller behavior. `rc admin service-account ls --user` already lists another user's keys.

### BREAKING service-account targetUser contract migration

`--user` on `rc admin service-account create` is additive and omitted from the request body when unset or empty. Existing creates without `--user` serialize the same body as before. This PR must be marked `BREAKING` because `docs/reference/rc/admin.md` is a protected CLI behavior contract. No JSON schema or config `schema_version` bump applies.

Link two sites for site replication and check the result:

```bash
rc admin replicate add site1 site2
rc admin replicate info site1
rc admin replicate edit site1 --site <DEPLOYMENT_ID> --name edge-eu --yes
rc admin replicate resync start site1 --site edge-eu --yes
rc admin replicate resync status site1 --site <RESYNC_NAME>
rc admin replicate status site1
```

Gracefully stop or restart a server:

```bash
rc admin service stop local
rc admin service restart local
```

Measure bounded client-to-server upload throughput without storing an object:

```bash
rc admin diagnostics client-devnull local --size 8MiB --timeout 30s --concurrency 1 --yes
```

## Behavior

Admin requests use the alias's explicit [management endpoint](alias.md) and require RustFS Admin API v5. For a stored alias, run `rc alias migrate <ALIAS> --admin-endpoint <URL>` and check `rc admin capabilities <ALIAS>`. The alias credentials must have permission for the requested operation. Aliases may include a trailing slash.

The client never retries a request against an older Admin API. If the outcome of a write is unknown, inspect the affected resource or run `rc admin operation <ALIAS> <NAME>` with the returned operation name before retrying.

`rc admin diagnostics health`, `rc admin diagnostics cluster`, and `rc admin diagnostics extensions` perform bounded read-only requests. Each JSON response for these three snapshot commands is limited to 8 MiB. The health command reads the authenticated RustFS health snapshot and is separate from public liveness or readiness probes. Its drive throughput and latency fields are live observations, not active benchmarks, and the command preserves the server's `unsupported_probes` list instead of claiming `mc support diag` parity. Cluster output represents `snapshot: null` as `initializing_or_unavailable`. Extension diagnostics read schemas and runtime capability summaries only; they never request extension instance configuration.

The diagnostic commands require capability discovery to classify the corresponding route as available. Authentication failures, unsupported routes, malformed JSON, and transport failures retain distinct exit codes.

## Scanner Cycle Recovery

Run `rc admin scanner status <ALIAS>` to inspect cycle recovery on the responding node. When RustFS supplies them, the text output shows the recovery state and reason separately from scan freshness. JSON output retains the complete `data.cycle_recovery` object.

If the scanner is blocked by invalid cycle state, run `rc admin scanner reset cycle <ALIAS> --yes` using an identity with `admin:ConfigUpdate`. This sends a full-rescan reset request. Success confirms that RustFS handled the cycle-state reset. Use `rc admin scanner status <ALIAS>` to follow subsequent scan progress.

## Observability Workflow

Scanner and storage snapshots use `GET /rustfs/admin/v5/scanner?view=DETAIL` and `GET /rustfs/admin/v5/storage?view=DETAIL`. Realtime metrics use the authenticated media stream at `GET /rustfs/admin/media/v5/realtime`.

| Command | Description |
| --- | --- |
| `rc admin scanner status <ALIAS>` | Classify scanner state as `healthy`, `stale`, `empty`, `partial`, or `disabled` and retain current server diagnostic fields. |
| `rc admin info storage <ALIAS> [--metrics]` | Show backend topology, disk health, and aggregate capacity; optionally include observed drive telemetry. |
| `rc admin metrics <ALIAS> [OPTIONS]` | Stream bounded realtime metric snapshots. |

`admin metrics` accepts these query and output options:

| Option | Description |
| --- | --- |
| `--scope <SCOPES>` | Comma-separated scopes: `scanner`, `disk`, `os`, `batch-jobs`, `site-resync`, `network`, `memory`, `cpu`, `rpc`, or `all`. |
| `--samples <1..120>` | Limit the number of server snapshots. Defaults to `1`. |
| `--interval <DURATION>` | Set the server sampling interval, for example `3s`. |
| `--host <HOST>` / `--disk <PATH>` | Restrict metrics to selected hosts or disks. Each option may be repeated. |
| `--by-host` / `--by-disk` | Request grouped host or disk metrics. |
| `--job-id <ID>` / `--deployment-id <ID>` | Restrict batch-job or site-resync metrics. |
| `--metrics-format normalized\|raw` | Emit v3 normalized JSON Lines or bounded raw server JSON records. |

Normalized metrics always use one compact v3 JSON object per line, including numeric samples, labels, per-sample timestamps, errors, partial/final markers, and the retained raw snapshot. Raw mode intentionally omits the v3 wrapper. The client rejects responses above 16 MiB, individual records above 1 MiB, and records beyond the requested sample count.

`admin info storage --metrics` checks for `GetStorage` and reads the same storage snapshot. It reports observed throughput, latency, utilization, and operation counters without running a benchmark. Missing observations appear as `unavailable` in human output and `null` in JSON.

Permission failures return the authentication exit code. A missing observability route returns `unsupported_feature`, allowing automation to distinguish an older RustFS server from missing credentials. Malformed and oversized responses fail without emitting partial normalized records.

## IAM Policy-Entity Inspection

`rc admin policy entities` reads all matching pages with `POST /rustfs/admin/v5/policyBindings:search`. Without filters it lists direct user and group policy bindings. Repeated `--user` and `--group` selectors become separate entries in `principals`. Repeated `--policy` selectors become entries in `policies`.

The command requires discovery to advertise `SearchPolicyBindings`. An unavailable method returns `unsupported_feature`, and permission denial remains an authentication error. Each response is limited to 16 MiB.

The schema-v3 `iam_policy_entities` result includes a client timestamp, direct user and group mappings, and a reverse index by policy. The command does not expand inherited group memberships. Secret keys, session tokens, and raw server error bodies are excluded.

## IAM Policy Detach

`rc admin policy detach` requires exactly one `--user` or `--group`. The CLI validates selectors before discovery and requires the `DetachPolicies` method. It looks up the current binding with `policyBindings:search`, sends its `etag` with `POST /rustfs/admin/v5/policyBindings:detach`, and checks the returned principal and remaining policies.

The schema-v3 `iam_policy_detach` result reports the target and the policies removed from its direct bindings in `detached`. Already absent policies appear in `unchanged` and `attached` is empty. A successful repeat with nothing left to remove reports `changed: false`. The encoded principal and policy selectors are limited to 512 KiB and each response to 16 MiB. Malformed and oversized replies fail without displaying their contents. Authentication denial, missing entities, unsupported routes, validation failures, conflicts, and network failures retain distinct error classes and exit codes.

## Bulk Access-Key Inspection

`rc admin access-key ls` defaults to the `builtin` provider. Repeat `--provider` or pass a comma-separated list to combine `builtin`, `ldap`, and `openid`. The CLI checks for `SearchAccessKeys` and keeps each provider's results and errors separate.

Without selectors, the CLI pages through `GET /rustfs/admin/v5/accessKeys` for the caller. Both `--user` and `--all` use `POST /rustfs/admin/v5/accessKeys:search`. The former sends the selected principals and the latter sends an empty `principals` list to request all visible owners. A denied search never falls back to the caller's keys.

Use repeated `--user` selectors for specific parent identities, no selector
for the caller's own identity, or `--all` for every identity visible to the
caller. `--all` conflicts with `--user`. `--key-type` accepts `all`,
`users-only`, `sts`, or `service-account`. At most 1,000 user selectors are
accepted; `--request-batch-size` bounds each request and defaults to 100.

Results are sorted by provider, parent, key type, and access key. `--offset`
and `--limit` select a deterministic output page; the default limit is 1,000
and the hard limit is 10,000. JSON uses the `iam_access_keys` output-v3 family
and includes `total`, `truncated`, and `next_offset`. Each record contains only
the access-key identifier, key type, provider, parent, status, expiration,
name, description, and implied-policy flag when RustFS supplied them. Secret
keys, session tokens, and unknown server fields are never retained in the
public response model.

Provider or selector failures are retained in `data.failures`. A page with any
failure exits non-zero; partial data uses exit code 1, while a uniform
all-failed result preserves the specific usage (2), network (3),
authorization (4), not-found (5), conflict (6), unsupported (7), or
interrupted (130) class.

```bash
rc admin access-key ls local --user alice --user bob
rc admin access-key ls local --provider builtin,ldap --all --key-type service-account
rc --json admin access-key ls local --provider openid --all --offset 100 --limit 100
```

## KMS Key Lifecycle Workflow

KMS management uses RustFS Admin API v5. The paths below are relative to `/rustfs/admin/v5`.

| Command | Description |
| --- | --- |
| `rc admin kms status <ALIAS>` | Show `NOT_CONFIGURED`, `CONFIGURED`, `RUNNING`, or `ERROR` and a non-secret service summary. |
| `rc admin kms configure <ALIAS> <--config-file PATH\|--stdin>` | Validate and install an initial Local, Vault KV2, or Vault Transit JSON configuration. |
| `rc admin kms reconfigure <ALIAS> <--config-file PATH\|--stdin>` | Replace configuration through RustFS's native stop, reconfigure, persist, and restart workflow. |
| `rc admin kms start <ALIAS>` | Start a configured KMS service. |
| `rc admin kms restart <ALIAS> --yes` | Force a KMS service restart after explicit confirmation. |
| `rc admin kms stop <ALIAS> --yes` | Stop KMS after explicit confirmation. |
| `rc admin kms roundtrip <ALIAS> <BUCKET> [--key-id KEY_ID] --yes` | Verify a real SSE-KMS object write/read cycle in an explicit existing bucket, using the configured default key when `--key-id` is omitted. |
| `rc admin kms key list <ALIAS> [--limit N] [--marker TOKEN]` | List native RustFS KMS keys with pagination. The limit range is `1..=1000`. |
| `rc admin kms key status <ALIAS> [KEY_ID]` | Show key metadata and lifecycle state, including `origin`, `keyManager`, and RFC 3339 `createTime` when available. When `KEY_ID` is omitted, use the configured default key ID. |
| `rc admin kms key create <ALIAS> [--name NAME] [--description TEXT] [--tag KEY=VALUE]...` | Create a key. Names are sent through RustFS's reserved `name` tag. Tags reject malformed, duplicate, reserved-name, and control-character input. |
| `rc admin kms key delete <ALIAS> <KEY_ID> [--pending-window-days 7..30] --yes` | Schedule deletion. The pending window defaults to seven days and `--yes` is mandatory. |
| `rc admin kms key delete <ALIAS> <KEY_ID> --immediate --yes --confirm-immediate` | Permanently destroy a key already pending deletion after two explicit confirmations. Immediate deletion cannot be cancelled. |
| `rc admin kms key cancel-deletion <ALIAS> <KEY_ID>` | Cancel a previously scheduled deletion. |
| `rc admin kms reload <ALIAS>` | Reload persisted cluster KMS configuration without resubmitting secrets (`POST /kms:reload`). A terminal `PARTIAL` result means the local reload succeeded but some peers have not confirmed it. The command succeeds with a warning and preserves `metadata.state` in JSON. |
| `rc admin kms clear-cache <ALIAS>` | Clear the server-side KMS metadata cache (`POST /kms:clearCache`). |
| `rc admin kms key status <ALIAS> [KEY_ID] --impact` | Include the configuration reference report (`GET /kmsKeys/{key}?includeImpact=true`) covering scanned and unscanned scopes. |
| `rc admin kms key delete <ALIAS> <KEY_ID> --immediate --yes --confirm-key-id <KEY_ID>` | Confirm the exact key ID for irreversible deletion (`POST /kmsKeys/{key}:destroy`). |
| `rc admin kms key rotate <ALIAS> <KEY_ID>` | Rotate a KMS key while retaining prior versions for decryption (`POST /kmsKeys/{key}:rotate`). |
| `rc admin kms key enable <ALIAS> <KEY_ID>` | Enable a disabled KMS key (`POST /kmsKeys/{key}:enable`). |
| `rc admin kms key disable <ALIAS> <KEY_ID>` | Disable an active KMS key (`POST /kmsKeys/{key}:disable`). |
| `rc admin kms key set-description <ALIAS> <KEY_ID> [<DESCRIPTION>\|--description TEXT\|--clear]` | Replace or clear a KMS key description (`PATCH /kmsKeys/{key}?updateMask=description`). |
| `rc admin kms key tag <ALIAS> <KEY_ID> [--tag KEY=VALUE]... [KEY=VALUE]...` | Add or overwrite non-reserved key metadata tags (`POST /kmsKeys/{key}:addTags`). |
| `rc admin kms key untag <ALIAS> <KEY_ID> [--tag-key KEY]... [KEY]...` | Remove non-reserved key metadata tag keys (`POST /kmsKeys/{key}:removeTags`). |
| `rc admin kms backup status <ALIAS> [--artifact]` | Show local backup readiness (`GET /kms/localBackupStatus`). Use `--artifact` for downloadable archive readiness (`GET /kms/backupStatus`). |
| `rc admin kms backup create <ALIAS> [--backup-id BACKUP_ID] [--artifact \| --request-id UUID]` | Create a named bundle under the server backup root (`POST /kmsLocalBackups`). Use `--artifact` to start a downloadable backup (`POST /kmsBackups`) and keep its operation ID for restore. |
| `rc admin kms restore <ALIAS> <BUNDLE> [--local] [--observed-generation N]` | Validate a server-side bundle with `POST /kmsLocalRestores:validate` or an archive with `POST /kmsRestores:validate`. The preflight leaves the target unchanged. |
| `rc admin kms restore abort <ALIAS> [--operation <OPERATION> \| --request-id UUID] --confirm-target-key-dir <PATH>` | Confirm the exact directory and abort an interrupted local restore (`POST /kmsLocalRestores:abort`). For an archive restore, supply its restore operation ID (`POST /kmsRestores/{restore}:abort`). |
| `rc admin kms rekey start <ALIAS> [--bucket BUCKET]... [--prefix PREFIX]` | Start a cluster-scoped bulk DEK envelope rekey sweep (`POST /kms:rekey`). |
| `rc admin kms rekey <status\|cancel> <ALIAS>` | Inspect progress or request cooperative cancellation of a bulk DEK rekey sweep (`GET /kms/rekeyStatus?view=FULL`, `POST /operations/{operation}:cancel`). |

`kms status` returns `state: NOT_CONFIGURED` successfully for an unconfigured service. For `RUNNING` it reads both `GET /kms` and `GET /kms/status`. The response includes backend checks, cache status and a `capabilities` matrix with fields such as `generateDataKey`, `enableDisable` and `scheduleDeletion`.

For JSON consumers, `configure`, `reconfigure` and `roundtrip` keep the schema-v3 `kms` success envelope. Other KMS commands return v5 resources, lists, receipts, previews or operations directly. Read `kmsKeys`, `nextPageToken` and `unreadableKeyIds` from key lists. Pass the next token to `--marker`. For a pending operation, use `rc admin operation <ALIAS> <NAME>` to check completion.

Key changes use the current key `etag`. If the server denies `DescribeKey` when scheduling, canceling or executing deletion, the CLI can retrieve the revision of that key alone with `GET /kmsKeys?deleteRevisionFor=<KEY_ID>`. This requires `ListKeys` and `DeleteKey` for the selected key. Immediate destruction also requires a pending deletion, a running Local backend on one node and explicit server opt-in. Historical object references are not scanned. If the outcome is unknown, inspect the key before taking further action.

Configuration is never accepted through field-specific command-line flags or positional JSON. Use exactly one of `--config-file PATH` or `--stdin`. Input is limited to 1 MiB and must match one strict `backend_type` request shape: `Local`, `VaultKV2`, or `VaultTransit`. Unknown fields, missing required fields, invalid URLs, relative Local key directories, zero timeout/retry/cache values, insecure production Vault transport, and unsafe Local key-file modes are rejected locally before network access. Vault addresses cannot contain URL credentials, query parameters, or fragments, which prevents hidden secrets from bypassing owned-buffer zeroization. During reconfiguration, an empty Vault Token retains the server-stored token. Initial configuration requires a non-empty token. For AppRole, both `role_id` and `secret_id` remain mandatory and partial credentials are always rejected.

On Unix, `--config-file` accepts only a regular non-symlink file with no group or other permission bits. Use mode `0600`. Standard input has no filesystem permission check and should come from a protected pipe or secret manager. Configuration output excludes Local master keys, Vault credentials, plaintext data keys, and ciphertext blobs.

Both configuration commands read `GET /kms/config?view=REVISION_ONLY`, then send the `etag` and a request ID to `POST /kms:configure` or `POST /kms:reconfigure`. Restart and stop require `--yes` before contacting the server.

`kms roundtrip` refuses to run without `--yes`. It generates exactly 4 KiB of random test content internally, writes one randomly named temporary object with explicit SSE-KMS headers, reads and compares the decrypted bytes without creating or reporting a digest, and always attempts permanent deletion even when write, read, or verification fails. The read is bounded to 4 KiB. Application-owned plaintext buffers are zeroized; the temporary object name, plaintext, ciphertext, digest, and generated key material never appear in debug, human, JSON, or error output. A successful v3 result reports only `bucket`, `key_id`, `passed`, `cleanup_passed`, and write/read/cleanup/total milliseconds. Cleanup failure is a distinct error, and a primary failure explicitly reports when cleanup also failed.

`kms key status --impact` reports configuration references and scan coverage. An unscanned scope cannot establish that a key is unused. To check actual encryption and decryption, use `kms roundtrip`. It reads the default key from `GET /kms` when `--key-id` is omitted and uses S3 for the object operations. It never calls a data-key generation route.

`kms restore` defaults to validation. Pass a bundle name under the server backup root for local recovery. A `create-kms-backup-<UUID>` operation ID selects a completed backup whose artifact the CLI downloads and stages for restore. A `kms-restore-<UUID>` upload ID selects an existing upload. Use `--local` when a local bundle name resembles an operation or upload ID. If validation fails or access is denied, the CLI stops without trying another source.

To apply a restore, stop the Local KMS service, prepare an empty target and supply both `--confirm-backup-id` and `--confirm-conflict-policy restore-into-empty-target`. A generic `--yes` cannot authorize restore. For a new restore, the CLI validates again and sends the returned `planId` in the same invocation to `POST /kmsLocalRestores` or `POST /kmsRestores`, preserving the observed generation. To abort an interrupted restore, keep the service stopped and confirm the exact target key directory. For a `PARTIAL` archive restore, keep the operation name from the error for `--operation`. A successful archive abort returns the same restore resource in state `CANCELED` with a new `etag`.

For local backup creation, confirmed restore and local abort, you can supply a lowercase UUIDv4 with `--request-id`. Otherwise the CLI generates one. If the outcome is unknown, inspect the target first. To replay, use the reported request ID with the same caller, deployment and arguments, including the original bundle, observed generation and confirmations where applicable. A new ID can create a second backup. The CLI never retries automatically.

For a local restore replay, also pass the reported `--plan-id` with `--request-id`. This sends the original confirmed request directly so the server can return its receipt even if the restored target is now populated. Without a receipt, the server still checks the plan and empty target before writing. Validation and archive operations reject these local replay flags.

## OIDC Administration

These commands target RustFS's native typed OIDC routes. They do not use LDAP compatibility
configuration or browser login endpoints:

| Command | Behavior |
|---|---|
| `rc admin idp openid list <ALIAS>` | List all effective persisted and environment-managed providers. |
| `rc admin idp openid get <ALIAS> <PROVIDER_ID>` | Read one exact `identityProviders/oidc:<PROVIDER_ID>` resource. |
| `rc admin idp openid validate <ALIAS> <PROVIDER_ID> --config-url URL --client-id ID` | Run live discovery validation without saving or changing server configuration. |
| `rc admin idp openid set <ALIAS> <PROVIDER_ID> [OPTIONS]` | Read the current provider, then create it or update selected fields. |
| `rc admin idp openid update <ALIAS> <PROVIDER_ID> [OPTIONS]` | Update an existing provider and fail if it does not exist. |
| `rc admin idp openid enable <ALIAS> <PROVIDER_ID> [--dry-run]` | Enable a persisted provider while preserving every other field. |
| `rc admin idp openid disable <ALIAS> <PROVIDER_ID> [--dry-run]` | Disable a persisted provider while preserving every other field. |
| `rc admin idp openid delete <ALIAS> <PROVIDER_ID> [--yes]` | Confirm the provider ID and delete one persisted provider at its current revision. Use `--yes` for automation. |

Provider output includes only the server's `credentialsConfigured` boolean. Client-secret
values are never accepted as command-line literals, sent in validation requests, or included in
human/JSON output. A replacement must use `--client-secret-stdin` or
`--client-secret-file <PATH>` together with `--replace-client-secret`. Secret files must be regular
files, must not be symbolic links, and on Unix must grant no group or other permissions. Omitting a
secret preserves the server-side value.

Set, update, enable, and disable read the current provider and reject environment-managed entries. A dry run lists the proposed fields without saving or running discovery validation. Use `validate` separately for live discovery checks. Creation uses `POST`. Updates send a `PATCH` with an update mask and the current `etag`.

Remote text is terminal-sanitized, response bodies are bounded, and unknown or incomplete provider
or mutation shapes fail closed. Missing/unsupported routes use the
`unsupported_feature` exit code, permission failures use the authentication exit code, a missing
exact provider uses `not_found`, conflicts use the conflict exit code, and locally invalid URLs use
the usage exit code.

JSON output returns the v5 provider, `identityProviders` list, validation result, dry-run preview, or deletion receipt directly. A delete reads the exact provider before mutation, refuses
environment-managed or otherwise non-editable providers, and requires an interactive confirmation
or `--yes` in non-interactive/JSON mode. A repeated delete returns deterministic `not_found`
without issuing DELETE. Validation supports repeated `--scope` and `--other-audience` options,
optional `--issuer`, claim-name overrides, and `--redirect-uri --static-redirect`. Mutation fields
use the same options, while `--clear-issuer`, `--clear-redirect-uri`,
`--replace-other-audiences`, and the paired boolean flags express explicit resets. Scopes must
include `openid`; URLs must be absolute HTTP(S) URLs. RustFS still applies its server-side outbound
URL safety policy before performing discovery.

`rc admin heal status <ALIAS>` reports aggregate background heal status. Save the `client_token` returned by `rc admin heal start` to inspect or cancel that job.

## Diagnostics Workflow

`rc admin diagnostics client-devnull` measures bounded client-to-server ingress throughput by sending zero-filled request bodies to the RustFS devnull endpoint. The server consumes the bytes without creating an object. The command requires credentials with `HealthInfoAdminAction` permission.

```bash
rc admin diagnostics client-devnull <ALIAS> \
  [--size <SIZE>] \
  [--timeout <DURATION>] \
  [--concurrency <N>] \
  --yes
```

| Option | Default | Limits and behavior |
| --- | --- | --- |
| `--size <SIZE>` | `8MiB` | Bytes sent by each request. The value must be greater than zero; binary byte units such as `MiB` are accepted. `size × concurrency` must not exceed `64MiB`. |
| `--timeout <DURATION>` | `30s` | Overall active-probe timeout. Use whole seconds from `1s` through `60s`. |
| `--concurrency <N>` | `1` | Number of simultaneous requests, from `1` through `4`. |
| `--yes` | none | Required confirmation because the command deliberately generates network load. |

After local validation and `--yes` confirmation, the CLI sends the signed upload directly to `POST /rustfs/admin/media/v5/speedTest`. It checks the server measurement before reporting throughput.

Every successful request must return a measured response with the exact kind `client-devnull`, `measured: true`, an `rx_bytes` value equal to the bytes sent by that request, and present, finite, positive duration and aggregate-write-throughput measurements. Each active-probe response body is limited to 64 KiB. Placeholder responses, oversized or incomplete measurements, non-finite or non-positive measurements, and byte-count mismatches are reported as unsupported rather than as successful results.

A successful result reports `requested_bytes`, `received_bytes`, `concurrency`, `elapsed_seconds`, and `aggregate_throughput_bytes_per_second`; human output presents the same values with readable units. Requested and received byte counts are aggregate values across all concurrent requests, and aggregate throughput is calculated from received bytes over client-observed elapsed time.

The active upload is attempted once per concurrent lane and is never retried. Reaching the timeout or pressing Ctrl-C cancels the in-flight requests and stops further body generation; Ctrl-C returns the interrupted exit status. The command does not run object read/write, server-to-client, network mesh, site, drive, or netperf probes, and it does not persist diagnostic payloads.

## Heal Workflow

`rc admin heal` manages cluster healing operations.

| Command | Description |
| --- | --- |
| `rc admin heal status <ALIAS>` | Show aggregate background heal status. |
| `rc admin heal status <ALIAS> --client-token <TOKEN>` | Show a token-scoped root recursive manual heal task. |
| `rc admin heal status <ALIAS> --bucket <BUCKET> [--prefix <PREFIX>] --client-token <TOKEN>` | Show a token-scoped manual heal task. |
| `rc admin heal start <ALIAS> [OPTIONS]` | Start a manual heal operation. |
| `rc admin heal stop <ALIAS> --client-token <TOKEN>` | Request cancellation of the named manual heal task. |
| `rc admin heal stop <ALIAS> --bucket <BUCKET> [--prefix <PREFIX>] --client-token <TOKEN>` | Stop a token-scoped manual heal task. |

`heal start` accepts these operation options:

| Option | Description |
| --- | --- |
| `-b, --bucket <BUCKET>` | Heal a single bucket. Omit this option to recursively heal all buckets. |
| `-p, --prefix <PREFIX>` | Limit a bucket heal to an object prefix. |
| `--scan-mode normal\|deep` | Select the scan mode. Defaults to `normal`. |
| `--remove` | Remove dangling objects or parts found by the heal scan. |
| `--recreate` | Recreate missing data. |
| `--dry-run` | Report what would be healed without applying changes. |

Use `--client-token` with the returned job ID or full `healJobs/<ID>` name. If supplied, `--bucket` and `--prefix` must match the original target. Stop sends the job's current `etag` and returns a cancellation receipt. It cannot stop aggregate background healing.

### MRF responsibility and integrity workflow

`rc admin heal mrf` observes retained responsibilities through the authenticated cluster API and routes explicit actions to their owning node. `rc admin integrity` independently selects objects from inventory, creates paused jobs, and saves a durable no-overwrite receipt before explicit resume. An idle queue, risk acceptance, audit result, or migrated copy does not clear an unverified MRF responsibility. See [recovery commands and receipts](../../recovery.md) for syntax, evidence interpretation, pagination, deployment qualification, unknown outcomes, and exit codes.

These commands use additive output v3 recovery families. Existing heal commands, output v1/v2, configuration schema and exit-code values are unchanged; scripts adopting these commands must handle semantic statuses such as `partial`, `accepted`, `unknown`, and `not_verified`.

## Decommission Workflow

`rc admin decommission` retires server pools from a cluster. The `POOL` argument can be a pool command line, comma-separated pool command lines, or a zero-based pool ID when `--by-id` is set.

| Command | Description |
| --- | --- |
| `rc admin decommission start <ALIAS> <POOL> [--by-id]` | Start decommissioning one or more pools. |
| `rc admin decommission status <ALIAS> [POOL] [--by-id]` | Show decommissioning status for all pools or one pool. |
| `rc admin decommission cancel <ALIAS> <POOL> [--by-id]` | Cancel decommissioning for a pool. |
| `rc admin decommission clear <ALIAS> <POOL> [--by-id]` | Clear failed or canceled decommissioning metadata for a pool. |

Use `rc admin pool list <ALIAS>` or `rc admin pool status <ALIAS>` to find pool IDs and pool command lines before starting a decommission.

## Rebalance Workflow

`rc admin rebalance` manages post-expansion data movement after server pools are added to a deployment.

| Command | Description |
| --- | --- |
| `rc admin rebalance start <ALIAS>` | Start a cluster rebalance operation. |
| `rc admin rebalance status <ALIAS>` | Show cluster-wide and per-pool rebalance status. |
| `rc admin rebalance stop <ALIAS>` | Stop a running rebalance operation. |

`rc admin expand` is an alias-oriented workflow for the same post-expansion rebalance step. The `expand` command is also available as `scale`.

## Service Control Workflow

`rc admin service` acts on one node. An alias alone selects the sole node of a single-node deployment. On a multi-node deployment, connect to the target process and supply `--node nodes/<ID>`, its quoted `--etag` from `GetCluster`, and `--reason <TEXT>` together. An optional `--request-id <UUID>` identifies the same request on that node.

| Command | Description |
| --- | --- |
| `rc admin service restart <ALIAS>` | Request a graceful shutdown for restart. The supervising process manager (systemd, Kubernetes) is responsible for relaunching the binary. |
| `rc admin service stop <ALIAS>` | Request a graceful shutdown. |
| `rc admin service freeze <ALIAS>` | Stop admitting new S3 mutations on the selected process. Reads, in-flight requests, and management remain available. |
| `rc admin service unfreeze <ALIAS>` | Clear the service freeze flag. |

The v5 receipt reports `accepted` and `state`. `REQUESTED` acknowledges admission of a stop or restart request. Restart relies on the process manager to relaunch the server. A freeze lasts until unfreeze or restart.

## Server Configuration Workflow

`rc admin config` manages the RustFS server configuration behind an alias. It does not modify the local `rc` alias configuration.

| Command | Description |
| --- | --- |
| `rc admin config get <ALIAS> <SUBSYSTEM[:TARGET]>` | Read a subsystem or named target. Secret-bearing fields are redacted again by the client before output. |
| `rc admin config set <ALIAS> <SUBSYSTEM[:TARGET]> <KEY=VALUE\|KEY=@PATH>... [--dry-run]` | Consult server help once per subsystem, read the current state, calculate a redacted diff, and apply the directive unless `--dry-run` is set. `KEY=@PATH` keeps a value out of process arguments. |
| `rc admin config delete <ALIAS> <SUBSYSTEM[:TARGET]> [KEY...] [--dry-run]` | Delete selected keys or the complete target after a redacted preflight diff. |
| `rc admin config help <ALIAS> <SUBSYSTEM> [KEY]` | Read the field schema for one subsystem. Admin API v5 does not support `--env` here. |
| `rc admin config history <ALIAS> [--count <N>]` | List recent revision names, creation times, and affected sections without submitted configuration values. |
| `rc admin config restore <ALIAS> <RESTORE_ID> [--dry-run\|--yes]` | Validate a saved configuration revision or apply it with explicit confirmation. |
| `rc admin config export <ALIAS> --file <PATH>` | Create a new, owner-private, redacted configuration file. Existing files are never overwritten. |
| `rc admin config import <ALIAS> --file <PATH> [--dry-run\|--yes]` | Validate and preview a complete configuration replacement from a file. Redacted secret placeholders are rejected. |
| `rc admin config module-switch get <ALIAS>` | Show effective and persisted notification/audit module switches and their sources. |
| `rc admin config module-switch set <ALIAS> [--notify on\|off] [--audit on\|off] [--dry-run]` | Update one or both persisted switches. Omitted switches retain their persisted value even when an environment override changes the effective value. |

Get, set and delete use v5 configuration directives by default. Pass `--api-version v5` to address individual sections instead. A section reset with `delete` requires explicit keys. Omit the flag to delete an entire target.

Set, delete, import, and module-switch dry runs calculate a preview without writing. Restore sends `POST /rustfs/admin/v5/configRevisions/{revision}:restore` with `validateOnly: true` for a server-side preview. Review it before applying. A real restore or full import requires `--yes`.

Configuration writes include the `etag` of the configuration, section, or module switches read for the change. If the revision has changed, read the current settings and review the proposed changes again. Restore and module-switch commands return the v5 operation, resource, or preview directly.

Exports are always redacted because secret values are not a portable client output contract. Replace any required secret values through an approved secret-management workflow before importing; `rc` rejects the `*redacted*` placeholder for secret-bearing fields.

Value files are limited to 1 MiB of single-line UTF-8 text. On Unix they must be regular, non-symlink files without group or other permissions; trailing line endings are removed. If server help metadata is incomplete or unavailable, `set`, `delete`, and `import` emit a warning and defer final validation to the mutation endpoint.

## Bucket Metadata Archive Workflow

`rc admin bucket-metadata` exports and imports the per-bucket configuration families supported by the RustFS Admin API v5 archive operations: policy, notification, lifecycle, encryption, tagging, quota, object lock, versioning, replication, and replication targets.

| Command | Description |
| --- | --- |
| `rc admin bucket-metadata export <ALIAS> --file <PATH> [--bucket <BUCKET>...] [--force]` | Export all buckets or an explicit selection to a deterministic, owner-private ZIP. The file is created atomically; `--force` is required to replace an existing path. |
| `rc admin bucket-metadata import <ALIAS> --file <PATH\|-> [--bucket <BUCKET>...] --conflict <fail\|overwrite\|skip> [--dry-run] [--yes]` | Validate a protected ZIP, compare it with current metadata, and apply the explicit conflict policy. Mutating imports require `--yes`; dry runs never send a mutation. |

Archives are bounded to 100 MiB compressed, 128 MiB expanded, 4,096 entries, and 16 MiB per entry. Entry paths must be exactly `<BUCKET>/<SUPPORTED_CONFIG>`; duplicate, empty, nested, traversal, and unknown entries fail before mutation. On Unix, file input must be a regular non-symlink file with no group or other permissions. Standard input is available through `--file -` for an explicitly protected pipeline.

Server exports redact replication-target credentials. The client never prints archive contents and rejects an import whose target metadata contains a missing or redacted secret, because importing it would overwrite a working credential. Supply real target credentials only through a protected archive or standard input.

`--conflict fail` stops before mutation if any imported config differs from current state. `overwrite` sends differing configs, while `skip` removes only conflicting entries from the outgoing archive. Identical entries are never resent. Missing destination buckets remain eligible for the server's create-on-import behavior, while a selected bucket absent from the source archive is a distinct not-found error.

Exports use `bucketMetadataExports` and download the completed artifact. A real import uploads the selected archive, calls `bucketMetadataImports` with `validateOnly: true`, and applies the returned plan. Do not retry an interrupted import blindly. Inspect each selected bucket for partial changes first. Successful JSON output uses output schema v3 with one `admin_operations` result per selected bucket.

## On-Demand Migration Workflow

`rc admin bucket migration` manages RustFS On-Demand Migration: a bucket names an external S3-compatible source bucket, a GET that misses locally is served from that source and stored locally in the same pass, and a background backfill job pulls the rest. It is the RustFS equivalent of Cloudflare R2 Sippy or Tigris shadow buckets. The server-side operations guide is `docs/operations/on-demand-migration.md` in `rustfs/rustfs`; the wire contract is pinned by the fixtures vendored under `crates/core/tests/fixtures/on_demand_migration/`.

Every command takes the local bucket as `<ALIAS>/<BUCKET>`.

| Command | Description |
| --- | --- |
| `rc admin bucket migration set <ALIAS>/<BUCKET> --provider <P> [--endpoint URL] --region <R> --source-bucket <B> [--prefix P] [--source-prefix SP] [--access-key AK [--secret-key SK] \| --public] [--path-style auto\|path\|virtual] [--skip-tls-verify] [--ca-cert FILE] [--head proxy\|local_only] [--range-get serve_and_backfill\|serve_only] [--source-error propagate\|not_found] [--no-preserve-etag] [--copy-tags] [--no-events] [--inline-max-bytes N] [--max-concurrent-pulls N] [--dry-run]` | Validate the configuration, probe the source (`HeadBucket` plus a one-key listing) and save it. `--dry-run` sends `PUT ...?dry-run=true`, which validates and probes without saving. |
| `rc admin bucket migration get <ALIAS>/<BUCKET>` | Print the saved configuration as a table. Credentials are shown as `REDACTED`. |
| `rc admin bucket migration rm <ALIAS>/<BUCKET>` | Remove the configuration. Idempotent; objects already pulled stay in place. |
| `rc admin bucket migration status <ALIAS>/<BUCKET> [--watch] [--interval SECONDS]` | Print the answering node's runtime status: source-hit ratio, migrated bytes, in-flight and queued pulls, breaker state, request and failure counters, and the last source error. |
| `rc admin bucket migration backfill start <ALIAS>/<BUCKET> [--prefix P] [--skip-existing always\|etag_or_size] [--dry-run]` | Start the background job that walks the source listing and pulls what is missing locally. `--dry-run` lists and counts without queuing anything. |
| `rc admin bucket migration backfill cancel <ALIAS>/<BUCKET>` | Ask the running job to stop at its next checkpoint. |
| `rc admin bucket migration backfill status <ALIAS>/<BUCKET> [--watch] [--interval SECONDS]` | Print the job checkpoint. With `--watch`, refresh one progress line every `--interval` seconds (default 2) until the job reaches a terminal state, then print the final checkpoint. |

### Secret handling

`set` needs the source secret key whenever `--access-key` is given. It is taken, in order, from `--secret-key`, from the `RC_ODM_SECRET_KEY` environment variable, or from a hidden terminal prompt. Prefer the variable or the prompt: a flag value lands in shell history and in `ps` output. The prompt is only offered when standard input is a terminal and output is human-readable; with `--json` or in a script the variable is required and a missing one is a usage error before any request is sent.

The server returns every credential as the placeholder `REDACTED`, and `set` replaces the configuration wholesale rather than merging into it. `rc` therefore refuses the placeholder as a secret: editing an existing configuration means passing the real secret again. `--public` configures anonymous access and is mutually exclusive with the credential flags.

`--endpoint` must be `scheme://host[:port]` with no path, query, fragment or embedded userinfo; it is optional only for `--provider aws`, where the server derives it from `--region`. `--ca-cert` reads a PEM bundle of at most 64 KiB. Arguments are validated before the secret is read, so a typo never costs a prompt.

### Output

Human output prints one aligned key/value table per document. `status` renders `served_by_source_ratio` exactly as the server reports it: a percentage when present and an em dash (`—`) when the server returns `null`, never zero, because a missing ratio and a zero ratio mean different things. `--json` wraps every result in output schema v3 with `type: on_demand_migration` and `data: {operation, bucket, result}`, where `result` is the server document with credentials redacted. `--watch` with `--json` emits one compact record per refresh on stdout; without `--json`, the backfill progress line is written to stderr so stdout carries only the final document.

Every response field is optional on the client with the server default, so an older server that omits a field still parses, and unknown fields from a newer server are ignored.

### Exit codes

| Condition | Code |
|---|---|
| Malformed target, missing or conflicting flags, invalid endpoint or CA file, configuration rejected by the server (`InvalidArgument`), module switch off (`OnDemandMigrationDisabled`) | usage (2) |
| Source unreachable during the probe (`OnDemandMigrationSourceUnreachable`), transport failure, 5xx | network (3) |
| Not authorized, or the licence denies the entitlement (`AccessDenied`) | authentication (4) |
| No configuration (`NoSuchConfiguration`), no such bucket, no backfill job recorded | not found (5) |
| A backfill job already holds the lease (409 `OnDemandMigrationBackfillRunning`) | conflict (6) |
| Route family absent (the server predates on-demand migration), or the provider was excluded at build time (501) | unsupported (7) |

A 404 that does not carry one of the route family's own error codes means the whole feature is missing from the server; `rc` prints `server does not support on-demand migration` and exits 7 rather than treating the bucket as unconfigured. Writes are never automatically retried: a `set` probes the source and a backfill start takes a lease, so a repeated request is a second decision.

## Site Replication Workflow

`rc admin replicate` manages multi-cluster site replication. Peer sites are given as configured alias names; their endpoints and credentials are resolved from the local alias store, so every participating site needs an alias with root credentials before running `add`.

| Command | Description |
| --- | --- |
| `rc admin replicate add <ALIAS> <ALIAS> [<ALIAS>...]` | Link two or more sites into a site replication cluster. The first alias receives the request. |
| `rc admin replicate info <ALIAS>` | Show the current site replication configuration. |
| `rc admin replicate edit <ALIAS> --site <DEPLOYMENT_ID\|NAME> [EDIT OPTIONS] --yes` | Update one exact peer using its current revision. |
| `rc admin replicate resync start <ALIAS> --site <DEPLOYMENT_ID\|NAME> --yes` | Start a resync for a remote site. Save the returned `name` for status and cancellation. |
| `rc admin replicate resync status <ALIAS> --site <RESYNC_NAME>` | Read the named run's progress, counters, and paginated bucket results. |
| `rc admin replicate resync cancel <ALIAS> --site <RESYNC_NAME> --yes` | Cancel the named active run using its current `etag`. |
| `rc admin replicate status <ALIAS> [OPTIONS]` | Show replication health, peer states, and any reported drift. |
| `rc admin replicate remove <ALIAS> --all` | Dissolve the entire site replication cluster. |
| `rc admin replicate remove <ALIAS> --site <NAME>` | Remove one or more named sites. Repeat `--site` per name. |

Use `rc admin replicate status` with `--site`, `--bucket`, `--policy`, `--user`, or `--group` to filter the report. Each filter accepts an ID or the matching V5 resource name and applies to every page.

The text report includes site health and drift. Use `--buckets`, `--users`, `--groups`, and `--policies` to select drift categories. Display options leave the V5 request and JSON output unchanged.

| Display option | Text output |
| --- | --- |
| `--buckets` | Show bucket drift. |
| `--users` | Show IAM user drift. |
| `--groups` | Show IAM group drift. |
| `--policies` | Show IAM policy drift. |
| `--metrics` | Show pending and failed queue counts when available. |

`edit` accepts these options:

| Option | Description |
| --- | --- |
| `--site <DEPLOYMENT_ID\|NAME>` | Select an exact deployment ID first, otherwise a unique exact site name. Partial matching is never used. |
| `--endpoint <URL>` | Replace the peer endpoint. The value must be an HTTP or HTTPS origin without user information, path, query, or fragment. |
| `--name <NAME>` | Rename the selected peer, including the local deployment when it is selected by deployment ID. |
| `--peer-alias <ALIAS>` | Register a verified peer management endpoint. Required for certificate changes. |
| `--verify-tls` | Require peer certificate verification. Admin API v5 rejects `--skip-tls-verify` for registration. |
| `--ca-cert <FILE>` | Register a certificate-only PEM CA bundle with the peer endpoint. The file is read with a 256 KiB bound. |
| `--clear-ca-cert` | Clear the peer's custom CA. Conflicts with `--ca-cert`. |
| `--yes` | Confirm the mutating read-modify-write operation. This is required before alias lookup or network access. |

`info` returns the v5 `siteReplication` resource, including the `sites` array. For peer edits, the CLI registers any verified management endpoint separately and patches the selected site's `displayName` and `s3Endpoint` with its current `etag`. Successful `edit` results retain the schema-v3 `admin_operations` envelope. If a write has an unknown outcome, inspect `info` before retrying.

`resync start` and `resync cancel` require `--yes`. Start selects a unique remote site by deployment ID or name. Only one resync can be active per remote deployment. For status and cancel, pass the returned `siteResyncs/<ID>` name or run ID to `--site`. These commands return the v5 run directly. Read `progress.state` and `failedBuckets`. A failed or conflicting run or a positive failed-bucket count produces exit code 1. If the run's revision changes, check its status again before cancelling.

For scripts migrating to V5, read `sites` at the top level of `replicate info --json`. Read `progress.state` from a resync response. The `data.operations[0].result` wrapper applies to `edit` only.

Site replication requires bucket versioning support on every site and replicates buckets, objects, IAM users, groups, policies, and service accounts across all linked sites. The server rejects loopback peer endpoints unless the deployment explicitly allows them (`RUSTFS_REPLICATION_ALLOW_LOOPBACK_TARGET=true`), which is intended for local testing only.

Global options shown in command syntax use the same meaning everywhere:

| Option | Description |
| --- | --- |
| `--format auto\|human\|json` | Select automatic, human-readable, or JSON output. |
| `--json` | Emit JSON output where the command supports structured output. |
| `--no-color` | Disable terminal colors. |
| `--no-progress` | Disable progress bars. |
| `-q, --quiet` | Suppress non-error output. |
| `--debug` | Enable debug logging. |

## Secret input for users and service accounts

`rc admin user add`, `rc admin service-account create`, and `rc admin service-account update` accept secret keys without placing them on the command line:

```bash
rc admin user add local analyst --secret-from-env ANALYST_SECRET
rc admin user add local analyst --secret-file ./analyst-secret.txt
rc admin service-account create local SA_ACCESS_KEY --secret-from-env SA_SECRET
rc admin service-account update local SA_ACCESS_KEY --secret-file -
```

The positional `SECRET_KEY` on `user add` and `service-account create`, and `--secret-key` on `service-account update`, remain supported for compatibility but expose the secret to other local users in the process list and save it in shell history. Prefer `--secret-from-env <NAME>`, `--secret-file <PATH>`, or `--secret-file -` (the first line of stdin). Secret sources are mutually exclusive, and `--secret-file` reads the first line with the same shape and bounds as password files.
