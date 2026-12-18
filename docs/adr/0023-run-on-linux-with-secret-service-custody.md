---
status: proposed
---

# Run on Linux with Secret Service custody

[Issue 118](https://github.com/FabienGreard/TouchGrassBar/issues/118) asks for
Linux support. This record extends the custody rules in
[ADR 0001](0001-keep-sensitive-provider-data-on-device.md) and the device rules
in [ADR 0022](0022-share-usage-across-macs.md). Where ADRs
[0002](0002-native-core-owns-provider-integrations.md),
[0011](0011-broker-desktop-data-through-rust-and-sqlite.md) and
[0015](0015-allow-a-deliberate-recovery-key-reveal-in-react.md) name Keychain,
Linux uses the Secret Service. The first supported configuration is x86-64
NixOS with KDE Plasma 6 on Wayland.

## Keep one native core

macOS and Linux use the same Rust core. Profile, pairing, recovery, usage
sync and Doomerboards use the same code and the same Convex contracts. Only
operating-system calls have a platform gate. The code names both targets and
does not use `unix`, so a new target must make a decision.

## Store secrets in the Secret Service

The Linux app keeps the items that macOS keeps in Keychain in the default
Secret Service collection. KWallet, GNOME Keyring and KeePassXC supply this
collection. Each item has the application, service and account attributes.
The service and account values are the same as the Keychain values. The
Convex JWT stays in memory.

The Secret Service has no protected keychain, access group or accessibility
class. The session wallet locks and unlocks the collection. Other processes in
the same session can read an unlocked item. This matches the trust boundary of
a Linux desktop session.

The app unlocks the collection before each search, because a locked collection
can hide its items. A locked, unavailable or dismissed collection is an error.
Only a search with no result is a missing secret. This rule prevents a second
Profile when the wallet is not ready. The app does not write a fallback file.

A new desktop session can have no stored collection. The app then reads no
secrets. GNOME Keyring also has a session collection in memory, which does not
count.
The first write asks the wallet to create the default collection, and the owner
selects its password.

## Platform behavior

- The tray menu has **Open TouchGrassBar**. AppIndicator reports no clicks.
- The package manager installs updates. The in-app updater stays off.
- XDG autostart starts the app at login. An app that runs from the Nix store
  reports launch at login as unavailable, because the store path changes on
  each upgrade.
- The folder picker uses the GTK native chooser and the XDG desktop portal.
- Links open with `xdg-open`. The copy of a provider launch command uses
  `wl-copy` or `xclip`.
- Failure Reports stay on macOS. This limits
  [ADR 0021](0021-send-bounded-failure-diagnostics.md), because the report has
  no platform field yet.
- Settings does not wait for an unlock prompt. It shows no Recovery Key while
  the collection is locked.

## Tell computers apart

The app says **computer** where it said Mac. Settings lists **Connected
computers** with the operating system and the generation number, for example
**Mac 1** and **Linux 2**. The wire names, the command names and the term Active
Mac do not change.

Each app sends its operating system, `macos` or `linux`, with its pairing,
session, list and key replacement requests. Convex keeps the last value on the device record. This
extends [ADR 0022](0022-share-usage-across-macs.md). The server still gets no
computer name, system version or hardware identifier. Only the trusted computers
of the Profile can read the value.

Older apps and servers do not supply the value. The list then shows
**Computer 1**. The field is optional and permanent. It needs no backfill and no
cleanup. A computer always knows its own operating system.

## Consequences

The Nix flake is the first Linux package. It builds the frontend from
`bun.lock` in a fixed-output derivation. A change to `bun.lock` needs a new hash
in `nix/package.nix`. The Linux CI job is not a required check yet. CI does not
build the flake, because the repository does not allow a Nix action.
