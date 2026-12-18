# TouchGrassBar

Check your Codex and Claude limits from your Mac menu bar or Linux system tray, and see how your token usage stacks up on the Doomerboard.

TouchGrassBar is an open, playful consumer project. It is not an employee-monitoring or productivity product.

Watch the 20-second demo. The Doomerboard shows sample scores.

https://github.com/user-attachments/assets/a82179e3-2654-40b3-8721-e5133dd9fd3d

## Install on macOS

Requires an Apple silicon Mac running macOS 15 or later.

1. [Open the latest release](https://github.com/FabienGreard/TouchGrassBar/releases/latest) and download the file ending in `_aarch64.dmg` under **Assets**.
2. Open the DMG and drag TouchGrassBar into **Applications**.
3. Launch TouchGrassBar from **Applications**, then click its menu bar icon.

[![Drag TouchGrassBar into the Applications folder to install it.](https://touchgrassbar.com/og.jpg)](https://github.com/FabienGreard/TouchGrassBar/releases/latest)

## Install on NixOS

Linux support is in preview. The first supported configuration is x86-64 NixOS
with KDE Plasma 6 on Wayland. The app keeps its secrets in the Secret Service,
so a wallet such as KWallet or GNOME Keyring must run in your session.

Run the app once:

```sh
nix run github:FabienGreard/TouchGrassBar
```

Or add the flake to your system configuration:

```nix
{
  inputs.touchgrassbar.url = "github:FabienGreard/TouchGrassBar";

  outputs = { nixpkgs, touchgrassbar, ... }: {
    nixosConfigurations.my-computer = nixpkgs.lib.nixosSystem {
      modules = [
        ({ pkgs, ... }: {
          environment.systemPackages = [
            touchgrassbar.packages.${pkgs.stdenv.hostPlatform.system}.default
          ];
        })
      ];
    };
  };
}
```

Open the app from the application launcher. Then select **Open TouchGrassBar**
in the tray menu. Nix updates the app, so the in-app updater is off. To start
the app at login, add `touchgrassbar` to your desktop autostart settings.

## Use the same Profile on your computers

Open **Settings → Profile** and save your TouchGrass ID and Recovery Key in a password manager. Select **Connected computers → Add a computer**. On the new computer, select **I have a Profile** during setup. Enter your TouchGrass ID and the pairing code within five minutes. Your computers can now send usage to the same Doomerboard score.

To disconnect a lost computer, open **Settings → Profile → Connected computers** on a trusted computer and select **Forget computer**. Save the replacement Recovery Key after you forget a computer. See [Profile and recovery](docs/product.md#profile-and-recovery) if you lose the key or replace all your computers.

## Contribute

See [Contributing to TouchGrassBar](CONTRIBUTING.md) to report a bug, propose a feature, or prepare a pull request. You can preview the desktop UI with sample data without a Mac signing identity.

## Workspace

- `apps/desktop` — Tauri, React, Vite, and Tailwind CSS
- `apps/landing` — Astro and Tailwind CSS
- `packages/backend` — Convex schema and functions
- `packages/contracts` — shared sanitized data contracts
- `packages/ui` — shared UI primitives and theme
- `packages/tooling` — strict TypeScript and Oxlint configuration

## Commands

Install [Bun](https://bun.sh), the stable Rust toolchain, and the macOS prerequisites for Tauri. For a fresh checkout, run the commands below. **`bun setup` replaces the root `.env.local` file.** Skip that step if you already have a local setup.

```sh
bun setup
bun env:check
bun quality
bun dev
```

`bun setup` installs dependencies and selects or creates an anonymous local
Convex deployment. You do not need a Convex account. Development commands read the root
`.env.local`, including commands started inside a workspace package.

`bun dev` starts the selected Convex backend, the signed native desktop app,
and the landing site. The desktop runner derives a visible development label
and isolated runtime namespace from the worktree. It uses the stable
`app.touchgrass.bar.dev` bundle identifier and the configured development
provisioning profile for Keychain access.

Use a package command when you need one surface:

```sh
cd apps/desktop && bun dev
cd packages/backend && bun dev
cd apps/landing && bun dev
```

The desktop command starts its required backend. Backend startup never changes
the deployment selection. Select cloud development explicitly when needed:

```sh
bun convex:login
bun convex:switch:dev
bun env:check
```

The switch commands write the selected profile and its target marker to the
root `.env.local`.

`convex:switch:local` fully replaces `.env.local` and selects a local deployment.
`convex:switch:dev` and `convex:switch:prod` fully replace `.env.local` with the
selected ignored environment profile. They do not change `.env.dev` or
`.env.prod`. `convex:deploy` deploys the backend to production and requires
explicit production authority. The backend package also exposes `convex` as a
direct Convex CLI passthrough, like the desktop package exposes `tauri`.

Build a real signed development application bundle with no Vite or Convex
server:

```sh
bun desktop:bundle
```

The hot development app and development bundle use the same development
Keychain service. The release workflow uses the production bundle identifier,
Developer ID signing, hardened runtime, timestamping, notarization, and
stapling. Its release environment must provide the production provisioning
profile through `APPLE_PROVISIONING_PROFILE_BASE64`. The workflow validates the
profile, certificate, final entitlements, embedded profile, notarization ticket,
and Gatekeeper result. `desktop:release` is available only to release CI and
never reads a developer `.env.local`.

Cleanup commands have separate data boundaries:

```sh
bun clean
bun reset
bun reset:bundle
bun reset:release
```

`clean` removes only build output and caches. Reset commands never clean build
output or caches. `reset` removes all development state in the worktree, then
creates a fresh local setup. It preserves every remote Convex deployment and
all production state. The command starts the reset without a confirmation
prompt. `reset:bundle` removes only the packaged development app data and shared
development Keychain items. It preserves the built app and local Convex data.
`reset:release` removes only the release app data and release Keychain items on
this Mac. It requires strong confirmation and never deletes the production
Convex database.

All JavaScript and TypeScript dependency management and scripts run through Bun. TypeScript tests use Vitest; native tests use Cargo. Rust is limited to the Tauri native core.

Read [CONTEXT.md](./CONTEXT.md), [the product definition](./docs/product.md), and [the architecture](./docs/architecture.md) before changing domain behavior.

Use `bun run audit:usage` to compare local token counts and API price estimates with ccusage and Tokscale. See the [usage audit guide](./docs/usage-audit.md) for privacy, scope, and tests with synthetic data.

## License

TouchGrassBar is available under the [MIT License](./LICENSE). Copyright (c) 2026 Fabien Greard.
