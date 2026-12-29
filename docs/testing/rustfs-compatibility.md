# RustFS compatibility baseline

The integration suite uses explicit RustFS releases so a new server image cannot change CLI behavior without review. For S3, the supported floor is `1.0.0-beta.9`, and the current target is `1.0.0-beta.10`.

The machine-readable contract is `.github/rustfs-compatibility.json`. It records each server image and classifies the S3 data plane, retired Admin API v3 (unsupported by `rc`, verified fail-closed on S3-only aliases), Admin API v4, Admin API v5 (`not-implemented` on `1.0.0-beta.9` and `1.0.0-beta.10`), streaming notifications, and deliberate server stubs. CI validates the contract, runs smoke tests against both releases, and publishes one `rustfs-compatibility-<version>` artifact per matrix entry.

Both historical images exercise S3 commands and verify that an S3 alias alone cannot send an Admin or quota request. The signed V3 and V4 probes describe those historical servers only. They are independent of the CLI.

The Admin V5 job builds a separate RustFS revision pinned in `.github/workflows/integration.yml`. Each test starts a fresh instance with separate loopback S3 and management listeners. It verifies cluster, server and disk information, Heal status, quota changes and ILM transition jobs. Clearing a quota returns `UNLIMITED` and a null limit, including on a subsequent read.

## Run locally

Run the management suite with a matching RustFS binary.

```bash
RC_REAL_RUSTFS_BINARY=/path/to/rustfs cargo test --locked --package rustfs-cli --features integration --test admin_v5_integration --test admin_ilm_real_backend -- --include-ignored --test-threads=1
```

Validate the contract without Docker:

```bash
python3 -m unittest scripts/tests/test_rustfs_compatibility.py
python3 scripts/rustfs_compatibility.py --check-repository
```

Start the target release:

```bash
docker compose -f docker/docker-compose.yml up -d
```

Start the supported floor:

```bash
RUSTFS_IMAGE=rustfs/rustfs:1.0.0-beta.9 \
  docker compose -f docker/docker-compose.yml up -d
```

## Update the baseline

1. Add the new semantic image tag to `.github/rustfs-compatibility.json`; never use a moving tag.
2. Update every capability expectation from RustFS release notes and route-level behavior. A registered route is not sufficient evidence that a capability is supported.
3. Keep a negative probe for every deliberate `NotImplemented` response. In beta.10, batch job start is the baseline negative probe.
4. Update the smoke matrix and Compose default to match the manifest target.
5. Run the contract checks and the full integration workflow before dropping an older release.

An expectation of `version-dependent` means the probe is intentionally not required on that release. It must not be interpreted as supported.
