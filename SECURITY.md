# Security policy

## Supported versions

Only the latest release gets security fixes. Run `approbo update` (or
`brew upgrade approbo`, or `cargo install approbo` again) to get it.

## Reporting a vulnerability

Please don't open a public issue for a security problem. Report it privately
through GitHub instead:
[**Report a vulnerability**](https://github.com/ZamboniL/approbo/security/advisories/new)
(the Security tab of this repository, then "Report a vulnerability").

Include what you can of:

- what an attacker can do, and what they need first (a repository you open, a
  crafted diff, a malicious plugin or grammar, network access);
- the steps or a small repository that shows it;
- the approbo version (`approbo --version`) and your platform.

The report stays private between you and the maintainers until a fix is
released. We'll confirm we've received it, keep you updated while we work on
it, and credit you in the advisory unless you'd rather not be named.

## What counts

approbo reads repositories and agent output that you may not have written, so
these are in scope:

- running a command, or reading or writing a file outside what approbo needs,
  because of a repository's contents: its files, diff, history or
  `.approbo.toml` (repository `checks` must not run before `approbo trust`);
- anything that lets one hook session's feedback reach another session, or
  changes what's sent back to the agent without the reviewer's decision;
- the self-update installing a binary that doesn't match the release's
  SHA-256 checksum, or from anywhere other than this repository's releases;
- the installer scripts or Homebrew formula fetching something other than the
  release they name.

Plugins, language packs, grammars and themes you install yourself run with
your permissions by design. A problem there is in scope only when approbo
loads one you didn't install.
