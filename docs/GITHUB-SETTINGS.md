# GitHub repository settings

## Merging to main

The default branch requires an up-to-date pull request, resolved review
conversations and two checks from the GitHub Actions app:

- `Native build and tests`
- `Dependency and workflow audits`

The ruleset blocks force pushes and deletion and has no bypass actors. Required
approvals are set to zero so the sole maintainer can merge their own tested
changes. Revisit the approval count when a second maintainer has write access.
The development AppImage runs on manual dispatch and release jobs run on tags.
Keep those jobs out of the PR requirements. [CI workflow](../.github/workflows/ci.yml) ·
[GitHub ruleset reference](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets/available-rules-for-rulesets)

## Actions and dependencies

The repository requires full commit SHAs for actions. The default workflow
token is read-only and cannot approve pull requests. Only the release
staging and publishing jobs request `contents: write`. When updating composite actions, check
their nested references too. The pinned zizmor action includes a SHA-pinned
SARIF upload step. [Pinned zizmor action](https://github.com/zizmorcore/zizmor-action/blob/1b4550e929643b8b26a62303c6bd64814271a4f1/action.yml) ·
[Actions security guidance](https://docs.github.com/en/actions/reference/security/secure-use)

The dependency graph, Dependabot alerts and security updates are enabled.
Dependabot reads the version-update schedule from the default branch. The
weekly schedule groups Cargo minor and patch updates and groups workflow
action updates. The limit of two open version-update PRs per ecosystem leaves
security fixes on GitHub's separate limit. [Dependabot configuration](../.github/dependabot.yml) ·
[Dependabot options](https://docs.github.com/en/code-security/reference/supply-chain-security/dependabot-options-reference)

## Releases

A tag ruleset blocks updates and deletions of `v*.*.*` tags from creation.
The `release` environment accepts only tags matching that pattern. The
workflow checks the stable version against Cargo.toml, tests the package
upgrades and Nix build, and uploads the archive, installer, native packages and
checksums to a draft. It publishes the release, advances the `stable` branch
to the tagged commit and deploys the signed repositories. Immutable
releases lock the assets and tag on publication. Ship a correction under a new
version. [Release workflow](../.github/workflows/release.yml) ·
[Deployment branches and tags](https://docs.github.com/en/rest/deployments/branch-policies) ·
[Immutable releases](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases)

Before tagging the first release with packages:

1. Enable GitHub Pages with **GitHub Actions** as the source. Configure the
   `github-pages` environment to accept the same release tags as `release`.
2. Set `PACKAGE_SIGNING_KEY` in the protected `release` environment to the
   ASCII-armored export containing the dedicated RSA signing key material.
   The runner needs an export it can use without an interactive passphrase.
   Keep the primary key offline when using a dedicated signing subkey.
   Set the environment variable `PACKAGE_SIGNING_FINGERPRINT` to the
   uppercase 40-character fingerprint of the public certificate.
3. Set `STABLE_REF_TOKEN` in the `release` environment to a fine-grained
   credential limited to the Oxilift repository with **Contents** and
   **Workflows** write permissions. The ref update may advance past commits
   that changed workflows. Add a ruleset for `stable` that blocks deletion
   and force pushes.
4. Keep the signer consistent across releases. Existing APT installations
   trust the key they added explicitly and need the replacement key before
   we switch signers. Release retries reuse any already-public RPM and
   its published checksum.

[GitHub Pages workflow configuration](https://docs.github.com/en/pages/getting-started-with-github-pages/using-custom-workflows-with-github-pages) ·
[APT archive authentication](https://manpages.debian.org/trixie/apt/apt-secure.8.en.html) ·
[GitHub ref update permissions](https://docs.github.com/en/rest/git/refs#update-a-reference)

## Security reporting and scanning

The [security policy](../SECURITY.md) links to the private vulnerability
reporting form. GitHub secret scanning and push protection are enabled.
CodeQL uses the default setup for Rust, Python and GitHub Actions.

Workflow runs from all outside contributors require maintainer approval.
Review proposed changes to workflows and scripts before approving a run from
a public fork. [Approving fork workflows](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/approve-runs-from-forks)
