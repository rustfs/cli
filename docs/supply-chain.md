# Release supply-chain records

Formal `v*` releases publish these supply-chain records on the GitHub Release after the native DEB/RPM packages are built:

- `rustfs-cli-<tag>.sbom.cdx.json` — CycloneDX 1.6 SBOM of the resolved `Cargo.lock` inventory across all workspace targets and features (including development dependencies; not an observed distribution inventory).
- `rustfs-cli-<tag>.provenance.json` — unsigned in-toto/SLSA-v1-shaped statement whose subjects cover every release archive and the four DEB/RPM packages, with per-target producer receipts recorded by the `build` job.
- `SHA256SUMS` — final manifest covering the archives, DEB/RPM packages, SBOM and provenance.
- `*.sigstore.json` — keyless Sigstore signatures for `SHA256SUMS`, the SBOM and the provenance, produced with cosign in `release.yml`.

Native packages, the supply-chain records, the final checksum manifest and Sigstore bundles are published to the GitHub Release. The R2 mirror receives the initial archive set only.

## Verify

```bash
gh release download v0.1.38 --repo rustfs/cli --pattern 'SHA256SUMS' \\
  --pattern 'rustfs-cli-v0.1.38.sbom.cdx.json' --pattern 'rustfs-cli-v0.1.38.provenance.json'
sha256sum --check --ignore-missing SHA256SUMS
for f in SHA256SUMS rustfs-cli-v0.1.38.sbom.cdx.json rustfs-cli-v0.1.38.provenance.json; do
  cosign verify-blob --bundle "$f.sigstore.json" \\
    --certificate-identity "https://github.com/rustfs/cli/.github/workflows/release.yml@refs/tags/v0.1.38" \\
    --certificate-oidc-issuer "https://token.actions.githubusercontent.com" "$f"
done
```
