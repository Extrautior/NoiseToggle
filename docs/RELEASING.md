# Releasing NoiseToggle

Releases are built and published by GitHub Actions from an annotated version tag. Do not build or upload release assets by hand.

## Prerequisites

- Write access to `Extrautior/NoiseToggle`.
- The `UPDATE_SIGNING_KEY` repository secret is set to the base64-encoded 32-byte Ed25519 seed for the NoiseToggle update key. The matching public key is embedded in `crates/noisetoggle/src/update_key.rs`. Never commit a private key.
- The matching public key must already be in the source being tagged.

## Release checklist

1. **Bump the version.** Edit `[workspace.package] version` in the root `Cargo.toml` (for example `1.0.0`). All workspace crates inherit it.
2. **If needed, bump the bundled Clip Studio pin.** Edit `packaging/clip-studio-bundle.json`:
   ```json
   {
     "version": "1.0.0",
     "asset": "NoiseToggleClipStudio-1.0.0-x64-Setup.exe",
     "url": "https://github.com/Extrautior/ClipStudio/releases/download/v1.0.0/NoiseToggleClipStudio-1.0.0-x64-Setup.exe",
     "sha256": "<lowercase hex>",
     "size": 123456789
   }
   ```
   The combined installer embeds those exact bytes and verifies `sha256` at build time. The Clip Studio release must already exist.
3. **Update `CHANGELOG.md`.** Move the entry from Unreleased into the new version with the date.
4. **Verify.** Run the release gate locally (`cargo test --workspace`, clippy as configured by CI). CI repeats it.
5. **Commit.** Use the project's normal commit identity. Do not credit an assistant in the commit.
6. **Tag and push.**
   ```powershell
   git tag -a v1.0.0 -m "NoiseToggle 1.0.0"
   git push origin master
   git push origin v1.0.0
   ```
   Tags must be `vX.Y.Z` with no prerelease or build metadata; the updater rejects those.
7. **Wait for the workflow.** GitHub Actions builds the binaries and installers, computes SHA-256 values, generates `update-manifest.json`, signs it into `update-manifest.json.sig` with `UPDATE_SIGNING_KEY`, and publishes the release.
8. **Verify the published release.**
   - Assets present and correctly named:
     - `NoiseToggle-1.0.0-x64-Setup.exe` (combined installer, optional Clip Studio payload)
     - `NoiseToggle-1.0.0-x64-Update.exe` (NoiseToggle-only installer/update package)
     - `NoiseToggle-1.0.0-x64.exe` (raw executable)
     - `update-manifest.json`, `update-manifest.json.sig`
     - `SHA256SUMS.txt`
   - The manifest names `"app": "noisetoggle"`, `"repository": "Extrautior/NoiseToggle"`, `"version": "1.0.0"`, `"tag": "v1.0.0"`.
   - The signature verifies against the embedded public key.
   - The release is not a draft and not marked prerelease (the updater ignores both).

## Manual verification of the manifest

With the public key from `update_key.rs`:

```powershell
# base64 signature -> bytes, then verify Ed25519 over the exact manifest bytes
```

Use any Ed25519 tool; the signature covers the exact bytes of `update-manifest.json` and is a single line of standard base64.

## If a release is wrong

- Delete the release and the tag, fix the source, bump to a new patch version, and release again. Do not move a published tag; the updater relies on immutable tags.
- If the signing key is suspected to be exposed, rotate the key pair: generate a new pair, ship the new public key in a release, and then publish updates signed with the new key. Older versions will not trust the new key, so coordinate a final update from the old key first.

## Versioning

- `MAJOR.MINOR.PATCH`.
- The updater only offers versions strictly greater than the installed one.
- Prereleases are allowed as Git tags only if you also accept that the in-app updater ignores them.
