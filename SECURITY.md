# Security policy

## Supported versions

Only the latest launcher release receives security fixes. The launcher updates itself, so users are expected to run the latest release.

## Reporting a vulnerability

Please do not open a public issue for a security problem.

Report it privately with GitHub private vulnerability reporting: open the Security tab of this repository and choose "Report a vulnerability".

## Scope

In scope:

- The signed self-update and content delivery, including signature checks and manifest and pointer handling.
- The elevated helper and its trust boundary.
- Path, junction and archive extraction handling.
- Settings files written by the launcher.

Out of scope:

- The game itself. Problems in the Generals Online game servers and services should be reported to the Generals Online team at https://www.generals.online.
- Denial of service against the CDN.
- Social engineering.

## What to expect

We acknowledge every report. Once a fix is ready, it is released as a normal signed launcher update.
