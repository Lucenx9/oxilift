# Agent instructions

Oxilift is a native Linux AppImage manager built with Rust, GTK 4 and libadwaita.

## Keep changes in scope

- Check review findings against the source. Compare with the base branch when the cause is unclear. When the task includes making changes, fix regressions introduced by the patch and issues that block the requested behavior. Report unrelated findings as follow-ups.
- If a proposed fix would expand the agreed scope, explain the tradeoff and ask the user before expanding it.

## Work in the right place

- Keep AppImage inspection, library state, desktop integration and update logic in [`oxilift-core`](crates/oxilift-core). Keep it independent of GTK.
- Read the [design spec](docs/DESIGN.md) before changing [`oxilift-gtk`](crates/oxilift-gtk) UI behavior or layout. Build widgets in Rust and follow the existing libadwaita patterns.
- Read the relevant [design decisions](docs/DECISIONS.md) before changing inspection, installation, updates, rollback or removal. Inspect AppImages without executing them, verify downloads before changing the library, and keep `Library` as the owner of library writes.
- Use the existing gettext helpers for user-facing strings. After changing translatable strings, regenerate the catalog and update affected translations using the [translation workflow](CONTRIBUTING.md#translations).
- Update the relevant design spec or decision when its guidance changes. Record the reasons for durable constraints that the source alone cannot explain.

## Verify APIs and tools

Your training data can be old. Before you use an API, a tool option or version-specific behavior, read the current primary source for the version in use.

- Rust and Cargo. Check [`Cargo.toml`](Cargo.toml) for the minimum Rust version and [`Cargo.lock`](Cargo.lock) for resolved dependencies. Read the [Cargo reference](https://doc.rust-lang.org/cargo/) or the crate's versioned documentation on [docs.rs](https://docs.rs/).
- GTK and libadwaita. Check the [GTK crate manifest](crates/oxilift-gtk/Cargo.toml) for enabled features and API floors. Read the [gtk-rs](https://gtk-rs.org/) or [libadwaita](https://gnome.pages.gitlab.gnome.org/libadwaita/doc/main/) documentation and check when the API was introduced.
- Tools and workflows. Read the installed tool's `--help` or MCP schema for options. Check [GitHub Actions documentation](https://docs.github.com/en/actions) and read each action's documentation at the revision pinned in the workflow.

## Verify the change

- Read the [build instructions](CONTRIBUTING.md#building) for setup and use [CI](.github/workflows/ci.yml) as the source for check commands and dependencies.
- Rust changes. Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and the workspace tests with the DwarFS reader setup from CI.
- Regression tests. Check observable behavior at the lowest layer that exposes the bug. Extend an existing test when it fits, and verify that the case fails without the fix when practical.
- User-visible changes. Exercise each affected entry point and any applicable cancellation, retry or rollback path in the running GTK app. For layout or input changes, check the relevant compact layout, large fonts and keyboard interaction described in the design spec. Capture before and after when it helps show a visible change. Keep PR-only captures out of commits.
- Tests that write user state. Use a temporary home and XDG directories. Use disposable AppImages for install, update, rollback and removal tests. Start isolated GTK tests with `dbus-run-session` to keep test launches and file opens separate from the desktop session.
- Installer or desktop integration changes. Run the relevant installer tests and native smoke test from CI. Use a temporary install prefix. Check the [release workflow](.github/workflows/release.yml) for changes to release packaging.
- Documentation-only changes. Check the diff and affected links. Run `git diff --check`.

## CodeScene

After changing code, run `code_health_review` on the changed source files. If Code Health drops, fix the issues, run the review again, and use `code_health_score` to confirm the result. Before finishing, run `pre_commit_code_health_safeguard` and finish only after it passes.

## Open a pull request

Open pull requests on request.

- **Branch.** Name each new branch `type/short-description`. Use lowercase words separated by hyphens, as in `fix/library-search-focus`.
- **Title.** Use `type(scope): description`, as in `fix(widget): restore keyboard focus`. Start the description with an English verb.
- **Type.** Use the same type in the branch name and the title. Choose `fix`, `feat`, `docs`, `test`, `refactor`, or `chore`.
- **Scope.** Use a scope when the PR focuses on one Oxilift component, such as `widget` for GTK UI or `release` for packaging. Use `type: description` when there is no single component in scope.
- **Body.** Use [Oxilift's pull request template](.github/pull_request_template.md) for the Summary and Verification sections.
- **CodeScene results.** In Verification, report any remaining Code Health regression or a safeguard run that checked zero files.
