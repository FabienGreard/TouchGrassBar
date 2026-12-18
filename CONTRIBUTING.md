# Contributing to TouchGrassBar

## Choose a change

Search [GitHub Issues](https://github.com/FabienGreard/TouchGrassBar/issues) first. If you want to work on an open issue, check for an active pull request (PR) and tell the author what you plan to do.

- **Report a bug.** Give the app version, macOS version, affected provider, steps, expected result, and actual result. Remove private data from logs and images.
- **Propose a feature.** Describe who needs it, what they want to do, and one example. Discuss large changes in an issue before you start.
- **Send a fix.** Fork the repository if you need write access. Clone your copy and create a branch from the latest `main`. Keep each PR to one change and its tests and documentation.

Before you change product behavior, read the [glossary](CONTEXT.md), [product definition](docs/product.md), and [architecture](docs/architecture.md). For a visible change, [capture the original state](#capture-and-attach-evidence) before you edit.

## Run locally

For a documentation change, you can preview the Markdown and check the links without starting the app.

For code changes, install the Bun version in [package.json](package.json). Run commands from the repository root.

1. In a fresh checkout, run `bun setup`. It installs dependencies and selects or creates a local Convex deployment. **It replaces the root `.env.local` file.** Skip setup if you already have a local environment.
2. Check that setup reports `Convex target: local`. For an existing setup, use `bun env:check`. This command also checks Mac signing. If only signing fails, you can still use the browser previews.
3. Choose a command below. Stop the server with Ctrl+C before you start another one.

| What you want to run                     | Command                              |
| ---------------------------------------- | ------------------------------------ |
| Desktop UI with sample data in a browser | `bun run --cwd apps/desktop dev:web` |
| Shared components in Storybook           | `bun run dev:ui`                     |
| Landing page                             | `bun run dev:landing`                |
| Local backend                            | `bun run dev:backend`                |
| Signed Mac app with sample data          | `bun run dev:desktop:fixture`        |
| Signed Mac app with the local backend    | `bun run dev:desktop`                |

For the native app, use an Apple silicon Mac with macOS 15 or later, Xcode, and stable Rust. The signed runner needs an Apple development identity and a provisioning profile for `app.touchgrass.bar.dev`. Run `bun env:check` to verify both.

Keep the backend local. Do not select a shared deployment or run a release for a contribution. Keep `.env.local`, `.convex/`, signing files, provider sessions, and recovery data out of Git and PRs.

## Check your change

Run the smallest test that covers the change first. For example, use `bun run --cwd apps/landing test` for the landing page or `bun run test:native` for Rust. For a bug, add a regression test when practical. Check that it fails before the fix and passes after it.

Run `bun run quality` for the full local check. It checks contracts, lint, types, tests, builds, React Doctor, and native tests. If you cannot run a check, report the reason and the checks you ran instead.

Review the diff against the target branch. Remove unrelated edits and temporary files. Follow the [release note rules](docs/release.md#user-facing-release-notes) for changes that affect users.

## Prepare the pull request

Push your branch and open a PR against `main`. Use the [PR template](.github/PULL_REQUEST_TEMPLATE.md) whether you write the PR yourself or use an agent. Give it a title that describes the result. Link the issue if there is one.

Give reviewers a short test they can repeat. Separate the expected result from what you observed. Include the evidence that applies to the change. Omit unused sections and routine CI output.

| Change                   | Evidence to include                                                                                  |
| ------------------------ | ---------------------------------------------------------------------------------------------------- |
| Visual change            | Label **Before** and **After** screenshots. Use the same data, theme, scale, and window size.        |
| Interaction or animation | Record a short clip from the initial state through the action to the result.                         |
| Desktop behavior         | Show each affected view. Check whether a setting also changes the panel or menu bar.                 |
| Landing page layout      | Show the changed area at phone and desktop widths. Give the widths.                                  |
| Bug fix                  | Give steps to trigger the bug, the old and new results, and the regression test result.              |
| Backend or native logic  | Name the tests and results. Include a relevant failure case or boundary value.                       |
| Performance              | Compare the same workload before and after. Give the machine, input size, units, and number of runs. |
| Documentation            | Link to the changed section and report link or preview checks.                                       |

If evidence is missing, say why and give the remaining check. Update the description and attachments when a later commit changes the result.

### Capture and attach evidence

1. Use sample data. For the desktop browser preview, open the URL that Vite prints. Append `?fixture=current&syncStatus=synced` for the panel or `?window=settings&fixture=current` for Settings. Use the signed fixture app to check the native menu bar. Label each capture as browser or native.
2. On macOS, press Shift-Command-5. Select the relevant area and take a screenshot or record the steps. Repeat with the same setup on your branch. For a new view, show the previous entry point.
3. Inspect the entire image or clip before you upload it. Exclude notifications, account names, TouchGrass IDs, pairing codes, Recovery Keys, and tokens. Save review files outside the repository.
4. [Drag the files into the PR description](https://docs.github.com/en/get-started/writing-on-github/working-with-advanced-formatting/attaching-files) under **Evidence**. Add a caption that tells the reviewer what to compare. Preview the PR and check that the files open.

For CLI or agent submissions, copy the template to `../quota-review/pr.md` beside the images in this example. Fill in the copy. Under **Evidence**, put `![Before, panel](./before.png)` and `![After, panel](./after.png)` on separate lines. If `gh pr create --help` lists [`--attach`](https://cli.github.com/manual/gh_pr_create), use it once per file from the repository root.

```sh
gh pr create --title "Show used quota in the panel" \
  --body-file ../quota-review/pr.md \
  --attach ../quota-review/before.png --attach ../quota-review/after.png
```

Use `gh pr view --json body` to check that GitHub URLs replaced the local paths. An upload can fail after GitHub creates the PR. In that case, repair the existing PR with `gh pr edit` or the GitHub editor.

## Example PR descriptions

These examples show how to organize three past changes. They use the results that the authors reported. The gaps identify evidence that the original descriptions did not include.

### [#131 · Show sample accounts on the landing page](https://github.com/FabienGreard/TouchGrassBar/pull/131)

**What changed and why** — Visitors can now compare work and personal accounts for each provider before they install the app.

**How to verify** — Start `bun run dev:landing`. Select a different Claude account with the keyboard. Check that the Claude limits change and the Codex selection stays the same. Repeat with the mouse at phone and desktop widths.

**Evidence** — All 12 landing tests passed. The author checked both layouts and tested the controls with a mouse and keyboard.

**Risks and gaps** — The description lacks before and after images at both widths and a clip of the account switch.

### [#136 · Make the menu bar follow Show used quota](https://github.com/FabienGreard/TouchGrassBar/pull/136)

**What changed and why** — After [#134](https://github.com/FabienGreard/TouchGrassBar/pull/134), the panel could show used quota while the menu bar still showed remaining quota. The app now sends the setting to the native menu bar at startup and when it changes.

**How to verify** — Use a quota other than 50%. Turn on **Settings → General → Show used quota**. Check that the menu bar switches to used quota immediately. Restart the app and check again. Turn the setting off to restore remaining quota.

**Evidence** — The diff adds a Rust test for the used share and a TypeScript test for changes to the setting.

**Risks and gaps** — The description gives no test results or native recording. A browser screenshot alone cannot confirm that the menu bar changed.

### [#129 · Isolate retention and sync status rules](https://github.com/FabienGreard/TouchGrassBar/pull/129)

**What changed and why** — Move Codex retention and sync status rules into separate Rust modules so reviewers can inspect each rule in isolation.

**How to verify** — Compare the moved functions in `retention.rs` and `sync_status.rs` with their previous definitions. Check that the token history and cost detail limits remain 60 and 30 days respectively.

**Evidence** — The author compared six function bodies and three constants. Only imports and visibility changed. All 281 focused native tests and 38 provider audit tests passed.

**Risks and gaps** — The description omits the focused test filters. Use `bun run test:native` to run the full native suite.
