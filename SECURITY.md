# Security policy

## Reporting a vulnerability

Please report security issues privately through GitHub's **Security → Report a vulnerability** (GitHub Security Advisories) on this repository. Do not open a public issue for a vulnerability before a fix is available.

Include the affected version, a description of the issue, and steps to reproduce. Please give us a reasonable window to investigate and release a fix before public disclosure.

## Supported versions

Security fixes are provided for the latest 1.x release. Older prerelease builds are not supported.

## Security model

NoiseToggle is a local Windows desktop application. It has no accounts, no telemetry, and no server-side component.

### Local integrations

- NVIDIA Broadcast, Discord/Vencord, Corsair iCUE and Elgato Wave Link are reached through local interfaces only. The HTTP bridges bind to loopback (`127.0.0.1`), require a random per-installation token, and are not reachable from the network.
- Bridge installers modify only the local application's files, keep a clean backup, validate the target version/layout and SHA-256 integrity, and refuse to overwrite an unexpected archive.
- After a change, NoiseToggle verifies the live effect state rather than trusting a saved value or a UI label.

### Automatic updates

- Update metadata and packages are fetched over HTTPS only, with no tokens and no credentials.
- Each release is described by `update-manifest.json` and a detached Ed25519 signature (`update-manifest.json.sig`). The app embeds its own public key and verifies the signature **before** parsing the manifest.
- The manifest must match the expected app id, repository, version, schema and x64 architecture. Versions equal to or lower than the installed version are refused (downgrade protection).
- Downloads are restricted to GitHub hosts, the declared size and SHA-256 are enforced while streaming, and the hash is re-checked immediately before the installer is launched.
- Private signing keys are never stored in the repository or the binary; they live only in the release environment and an offline backup.

### Installer

- Per-user installation without elevation.
- A single-instance setup mutex prevents concurrent installers.
- Files are staged, the old installation is backed up, the new files are committed, and a post-install version check must pass. On failure, files and registry entries are rolled back.
- The installer never removes user data.

## Code signing

The Windows binaries are **not Authenticode-signed**. Windows SmartScreen may therefore warn that the publisher is unknown. This is expected. Release integrity is protected by the signed update manifest and the published `SHA256SUMS.txt`; verify the latter if you want to confirm a download.

## Out of scope

- Warnings caused solely by the absence of Authenticode signing.
- Issues that require modifying a third-party application (NVIDIA Broadcast, Discord, iCUE, Wave Link) outside NoiseToggle's documented bridge actions.
- Vulnerabilities in third-party applications or in FFmpeg/mpv themselves; report those upstream.
