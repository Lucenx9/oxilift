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
publisher requests `contents: write`. When updating composite actions, check
their nested references too. The pinned zizmor action includes a SHA-pinned
SARIF upload step. [Pinned zizmor action](https://github.com/zizmorcore/zizmor-action/blob/53290badfa369cb0bf7ad16342cb62c2fa47ac7b/action.yml) ·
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
workflow checks the stable version against Cargo.toml, verifies the archive
checksum and uploads the archive, checksum and installer to a draft before
publishing. Immutable releases lock the assets and tag on publication. Ship a
correction under a new version. [Release workflow](../.github/workflows/release.yml) ·
[Deployment branches and tags](https://docs.github.com/en/rest/deployments/branch-policies) ·
[Immutable releases](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases)

## When Oxilift becomes public

- Before changing visibility, review the Git history and previous Actions logs
  for material unsuitable for publication. GitHub makes the workflow history
  and logs public at the switch. [Visibility changes](https://docs.github.com/en/repositories/managing-your-repositorys-settings-and-features/managing-repository-settings/setting-repository-visibility)
- Enable private vulnerability reporting and link the reporting form from the
  security policy. Verify repository secret scanning and push protection. Enable
  CodeQL default setup and check its first scan. [Private reporting](https://docs.github.com/en/code-security/how-tos/report-and-fix-vulnerabilities/configure-vulnerability-reporting/configure-for-a-repository) ·
  [Push protection](https://docs.github.com/en/code-security/concepts/secret-security/push-protection) ·
  [CodeQL default setup](https://docs.github.com/en/code-security/how-tos/find-and-fix-code-vulnerabilities/configure-code-scanning/configure-code-scanning)
- Require approval for workflow runs from outside collaborators. Review
  proposed changes to workflows and scripts before approving a run from a
  public fork. [Approving fork workflows](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/approve-runs-from-forks)
