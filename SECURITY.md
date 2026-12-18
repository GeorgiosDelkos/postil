# Security policy

## Reporting a vulnerability

Report a vulnerability privately, not in a public issue, pull request or discussion.

Open the repository's [Security tab](https://github.com/GeorgiosDelkos/postil/security) and
choose **Report a vulnerability**, or go straight to the
[new advisory form](https://github.com/GeorgiosDelkos/postil/security/advisories/new). The report
is visible only to you and the maintainer.

A useful report says:

- the version or commit of Postil, and the version of macOS;
- what an attacker can do, and what they need for it (a repository you open, a file in it, a
  pull request, a network position);
- the steps to reproduce it, with a proof of concept if you have one.

## What to expect

Postil has one maintainer. A report is acknowledged within a week. If it is confirmed, the fix is
prepared in a private advisory, released, and the advisory is then published with credit to the
reporter, unless you ask not to be named.

## Supported versions

Postil is early (0.x) and built from source: only the `main` branch gets security fixes, and
the latest release once there is one.

## Scope

Postil is a desktop application that reads git repositories and talks to GitHub through the
tools already on your machine. In scope are flaws in Postil itself: a repository, file or pull
request that makes it run code, read or write outside what it was opened on, or leak
credentials; and flaws in the release workflow or the published archives.

A vulnerability in a dependency belongs with that dependency's project, unless Postil's use of
it is what makes it exploitable.
