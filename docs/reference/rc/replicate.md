# rc replicate

## Purpose

`rc replicate` manages bucket replication configuration and status. It is a legacy-compatible command; prefer `rc bucket replication` for new scripts.

## Syntax

```bash
rc [GLOBAL OPTIONS] replicate <COMMAND>
rc replicate add [OPTIONS] --remote-bucket <TARGET_ALIAS/BUCKET> <SOURCE_ALIAS/BUCKET>
rc replicate update [OPTIONS] --id <ID> <SOURCE_ALIAS/BUCKET>
rc replicate list [OPTIONS] <SOURCE_ALIAS/BUCKET>
rc replicate status [OPTIONS] <SOURCE_ALIAS/BUCKET>
rc replicate diff [--prefix <PREFIX>] <SOURCE_ALIAS/BUCKET>
rc replicate remove [OPTIONS] <SOURCE_ALIAS/BUCKET>
rc replicate export [OPTIONS] <SOURCE_ALIAS/BUCKET>
rc replicate import [OPTIONS] <SOURCE_ALIAS/BUCKET> <FILE>
rc bucket replication check [OPTIONS] <SOURCE_ALIAS/BUCKET> --yes
rc bucket replication resync start [OPTIONS] <SOURCE_ALIAS/BUCKET> --yes
rc bucket replication resync status [OPTIONS] <SOURCE_ALIAS/BUCKET>
```

## Parameters

| Parameter | Description |
| --- | --- |
| `SOURCE_ALIAS/BUCKET` | Source bucket for replication. |
| `--remote-bucket TARGET_ALIAS/BUCKET` | Destination bucket for a new rule. |
| `--id` | Rule identifier to update or remove. |
| `--replicate` | Comma-separated flags: `delete`, `delete-marker`, `existing-objects`. |
| `--priority` | Rule priority. Defaults to `1` for new rules. |
| `--storage-class` | Destination storage class override. |
| `--bandwidth` | Bandwidth limit in bytes per second; `0` means unlimited. |
| `--sync` | Enable synchronous replication. |
| `--prefix` | Key prefix filter for rules or a replication diff scan. |
| `--healthcheck-seconds` | Health check interval. Defaults to `60` for new rules. |
| `--disable-proxy` | Disable replication proxy. |
| `--all` | Remove all rules. |
| `--force` | Force operation even if capability detection fails. |
| `--target-arn` | Select one configured replication target for resync start or status. |
| `--older-than` | Resync objects older than a positive duration such as `7d10h31s`. |
| `--reset-id` | Supply a caller-controlled resync ID; omit it to use the server-generated ID. |
| `--yes` | Confirm an active target check or resync start. |

## Examples

```bash
rc bucket version enable local/reports
rc bucket version enable backup/reports
rc bucket replication add local/reports --remote-bucket backup/reports --replicate delete,existing-objects
rc replicate status local/reports
rc bucket replication diff local/reports --prefix quarterly/2026/
rc replicate export local/reports > replication.json
rc bucket replication check local/reports --yes
rc bucket replication resync start local/reports --target-arn arn:rustfs:replication::id:archive --older-than 30d --yes
rc bucket replication resync status local/reports --target-arn arn:rustfs:replication::id:archive
```

## Behavior

Replication generally requires versioning on source and destination buckets. The target bucket is resolved through its own alias, so configure both source and destination aliases before adding rules.

`replication add` reuses the remote target when the source bucket already has one for the same endpoint, bucket, and access key. The settings named on the command line are then applied to that target, which changes them for every rule that uses it, and settings that are not named keep their values: the default bandwidth limit of `0` and health check interval of `60` seconds apply only to a target that the command creates. When the destination alias uses `https` and the stored target `http`, or the reverse, the target changes to the scheme of the alias, and its TLS settings become the ones on the command line or the defaults. The storage class of an existing target cannot change, so `--storage-class` exits with code 7 unless it names the current storage class. If the rule cannot be stored, `rc` removes a target that this command created, or restores the settings that it changed on an existing one, and exits with a non-zero code. The command lists the bucket's targets first, so the source credentials need permission to read them as well as to set them.

`replication update` changes only the target settings named on the command line. `--insecure` and `--ca-cert` make the server replace the target's whole connection settings, including the secret key, which target listings never return. `rc` takes the secret key from an alias that has the same endpoint and access key as the target, and exits with code 5 before changing anything when there is none. The server fixes a target's storage class when it creates the target, so `--storage-class` exits with code 7 unless it names the current storage class.

`replication import` applies the bandwidth, sync, health check, proxy, and path values in the file to a target that already exists on the bucket. The same alias and storage class rules apply when the file changes that target's TLS settings, access key, or storage class. An import stops at the first target that fails and keeps the updates it already made to earlier targets. Files exported by `rc` 0.1.40 or earlier can record a bandwidth limit of `0` for a target that has one, so check that value before importing them.

`replication diff` calls the RustFS Admin API to scan object versions that are pending or failed replication. It reports object keys, version IDs, delete-marker state, sizes, replication statuses, and last-modified timestamps. The [management endpoint](alias.md) receives `POST /rustfs/admin/v5/replicationDiffs` with the bucket and optional `--prefix` in the request body. The CLI downloads the completed report.

The downloaded report is limited to 8 MiB. JSON output uses output schema v3 with the `replication` family and `diff` operation. Unknown server fields are preserved under `extensions`.

The server may stop after its bounded scan and return `truncated: true`. Such output is explicitly partial and non-resumable. Narrow `--prefix` and run the command again; do not interpret an empty truncated result as proof that no backlog exists. The command does not provide time-range, metrics, MRF, or resume-token behavior.

`replication check` is an active validation probe, not a read-only configuration check. RustFS writes a small temporary object to every selected target and exercises replication delete permissions before cleaning it up. A target-side failure can prevent complete cleanup, so the command requires `--yes`. A successful beta.10 response is empty; a failed response describes only the first target failure selected by the server. The CLI does not fabricate a per-target validation report.

Use least-privilege source credentials with `s3:PutReplicationConfiguration` for `replication check`. Resync start and status require `s3:ResetBucketReplicationState`; the CLI does not call an Admin-v4 capability endpoint before these signed S3 requests.

`resync start` uses RustFS signed S3 extension routes rather than the Admin API. Omitting `--target-arn` lets the server select the only enabled target with existing-object replication; multiple eligible targets require an explicit ARN. Omitting `--reset-id` preserves the ID generated by the server. Starting another resync for an already-running target is not an atomic conflict-checked operation in RustFS beta.10.

`resync status` is stateless on the client and reads persisted server status. The `last_updated_at` field corresponds to RustFS beta.10's `EndTime` response field, which is populated from the latest update even while a resync is pending or ongoing. The optional server error field is returned when present, but beta.10 does not reliably aggregate or persist it; counts and sizes are the durable failure indicators. An unknown target ARN produces a successful empty target list. Bucket resync cancellation is not exposed because beta.10 has no public cancel route.

JSON output for check, start, and status uses schema v3 with type `replication_operations`. Response and error bodies are limited to 1 MiB.

Global options shown in command syntax use the same meaning everywhere:

| Option | Description |
| --- | --- |
| `--format auto\|human\|json` | Select automatic, human-readable, or JSON output. |
| `--json` | Emit JSON output where the command supports structured output. |
| `--no-color` | Disable terminal colors. |
| `--no-progress` | Disable progress bars. |
| `-q, --quiet` | Suppress non-error output. |
| `--debug` | Enable debug logging. |
