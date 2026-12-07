# Security Policy


## Browser sign-in links and Tailscale access

OpenSUI browser sign-in links carry a random 256-bit single-use code in the URL fragment. The daemon stores only a BLAKE3 hash of each code in memory, expires outstanding codes after 15 minutes, and never writes codes to logs. Redeeming a code creates a 30-day sliding browser session in an HttpOnly SameSite=Strict cookie. Tailscale membership alone is never authentication: automatic Tailscale listeners only control network reachability and accept TCP peers from Tailscale address ranges; every browser still needs a valid sign-in link or existing session.

## Reporting a Vulnerability

Please report OpenSUI security vulnerabilities privately through GitHub's private vulnerability reporting:

https://github.com/nexus-tech-th/opensui/security/advisories/new

Do **not** report vulnerabilities in public issues, pull requests, discussions, chat channels, or social media.

A helpful report includes:

- the affected OpenSUI version or commit and the platform you tested;
- the security impact and the attacker or trust-boundary assumptions;
- clear reproduction steps, a proof of concept, or a minimal failing case;
- relevant configuration, daemon logs, or error output with secrets and personal data redacted;
- any mitigation or fix direction you already know; and
- your preferred contact and coordinated-disclosure expectations.

## Supported Versions

While OpenSUI is in the `0.x` series, only the latest published release is supported with security fixes. Please upgrade to the latest release before verifying whether a reported issue still exists.

## Response

We will acknowledge private reports as soon as we can, review them, and may ask follow-up questions while preparing a fix.

## Bug Bounty

OpenSUI does not currently offer a bug bounty or monetary reward program.
