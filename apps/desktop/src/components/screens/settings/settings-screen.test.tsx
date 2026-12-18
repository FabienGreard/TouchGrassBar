import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, test } from "vitest";

import { ProfileSettings } from "./profile-settings";
import { SettingsScreen } from "./settings-screen";

const providers = [
  {
    displayName: "Codex",
    enabled: true,
    provider: "codex",
    state: "detected",
  },
  {
    displayName: "Claude",
    enabled: false,
    provider: "claude",
    state: "not-installed",
  },
] as const;

describe("settings screen", () => {
  test.each([true, false, null])(
    "hides the Settings action when approval is not required and login startup is %s",
    (launchAtLogin) => {
      const markup = renderToStaticMarkup(
        <SettingsScreen launchAtLogin={launchAtLogin} onOpenLoginItemsSettings={() => undefined} />,
      );

      expect(markup).not.toContain("Open System Settings");
      expect(markup).not.toContain("Could not open. Try again");
    },
  );

  test("shows the macOS approval block with an unchecked switch and a Settings action", () => {
    const markup = renderToStaticMarkup(
      <SettingsScreen
        launchAtLogin={false}
        launchAtLoginRequiresApproval
        onOpenLoginItemsSettings={() => undefined}
      />,
    );

    expect(markup).toContain("macOS approval required.");
    expect(markup).not.toContain("Allow TouchGrassBar in System Settings");
    expect(markup).toContain("Open System Settings");
    expect(markup).toMatch(
      /<button(?=[^>]*aria-label="Open at login")(?=[^>]*aria-checked="false")[^>]*>/,
    );
  });

  test("uses the approved native-sheet composition", () => {
    const markup = renderToStaticMarkup(<SettingsScreen />);

    expect(markup).toContain('data-slot="native-window"');
    expect(markup).toContain('aria-current="page"');
    expect(markup).toContain("General");
    expect(markup).toContain("Open at login");
    expect(markup).toContain("Providers");
    expect(markup).toContain("Profile");
    expect(markup).toContain("View on GitHub");
    expect(markup).toContain('data-slot="switch"');
    expect(markup).not.toContain("Preferences");
    expect(markup).not.toContain("Control the spiral.");
  });

  test("keeps the Recovery Key hidden until the deliberate reveal", () => {
    const markup = renderToStaticMarkup(<ProfileSettings />);
    const developmentMarkup = renderToStaticMarkup(
      <ProfileSettings onStartRecovery={() => undefined} />,
    );
    const readyMarkup = renderToStaticMarkup(
      <ProfileSettings
        onRevealRecoveryKey={() => undefined}
        profile={{
          displayName: "Tester",
          recoveryKeySuffix: "K9m",
          touchGrassId: "TG-234567",
        }}
        profileProvisioning="ready"
      />,
    );
    const revealedMarkup = renderToStaticMarkup(
      <ProfileSettings
        onHideRecoveryKey={() => undefined}
        profile={{
          displayName: "Tester",
          recoveryKeySuffix: "K9m",
          touchGrassId: "TG-234567",
        }}
        profileProvisioning="ready"
        recoveryKey={"2".repeat(48)}
      />,
    );

    expect(markup).toContain("Profile unavailable");
    expect(markup).not.toContain("Fabien");
    expect(markup).not.toContain("#TG-7K4P9D");
    expect(markup).not.toContain("Profile security");
    expect(markup).toMatch(/<h2[^>]*>Recovery<\/h2>/);
    expect(markup).toContain("Save your TouchGrass ID and Recovery Key");
    expect(markup).toContain("Recovery Key unavailable");
    expect(markup).not.toContain("Stored in the secure storage of this computer.");
    expect(markup).not.toContain("local macOS Keychain");
    expect(markup).not.toContain('type="password"');
    expect(markup).not.toContain('data-slot="masked-recovery-key"');
    expect(markup).toContain("Recover a Profile");
    expect(markup).toMatch(
      /<button[^>]*data-variant="primary"[^>]*disabled=""[^>]*>Enter Recovery Key…<\/button>/,
    );
    expect(markup).not.toContain("Recover on this computer");
    expect(markup).not.toContain("TG-RK-");
    expect(developmentMarkup).toMatch(/<button[^>]*>Enter Recovery Key…<\/button>/);
    expect(developmentMarkup).not.toContain('type="password"');
    expect(readyMarkup).toContain("Stored in the secure storage of this computer.");
    expect(readyMarkup).toContain('aria-label="Copy TouchGrass ID TG-234567"');
    expect(readyMarkup).toContain('data-copy-status="idle"');
    expect(readyMarkup).toContain('data-copy-feedback="idle"');
    expect(readyMarkup).not.toContain(">Copy ID<");
    expect(readyMarkup).toContain('data-slot="input"');
    expect(readyMarkup).toContain('data-slot="masked-recovery-key"');
    expect(readyMarkup).toContain('value="••••••••••••K9m"');
    expect(readyMarkup).toMatch(/<button[^>]*data-variant="ghost"[^>]*>View<\/button>/);
    expect(readyMarkup).not.toContain('aria-label="Copy Recovery Key"');
    expect(readyMarkup).not.toContain("2".repeat(48));
    expect(revealedMarkup).toContain('data-slot="revealed-recovery-key"');
    expect(revealedMarkup).toContain("<textarea");
    expect(revealedMarkup).toContain('autofocus=""');
    expect(revealedMarkup).toContain('rows="2"');
    expect(revealedMarkup).toContain('wrap="soft"');
    expect(revealedMarkup).toContain("break-all whitespace-pre-wrap");
    expect(revealedMarkup).toContain(`>${"2".repeat(48)}</textarea>`);
    expect(revealedMarkup).toContain('aria-label="Copy Recovery Key"');
    expect(revealedMarkup).toContain('data-copy-status="idle"');
    expect(revealedMarkup).toContain('data-copy-feedback="idle"');
    expect(revealedMarkup).toMatch(/<button[^>]*data-variant="ghost"[^>]*>Hide<\/button>/);
  });

  test("shows one bounded recovery failure message", () => {
    const markup = renderToStaticMarkup(
      <ProfileSettings recoveryFailed onStartRecovery={() => undefined} />,
    );

    expect(markup).toContain("Profile recovery failed. Try again.");
    expect(markup).toContain('aria-live="polite"');
  });

  test("presents Profile Pending without inventing a public ID", () => {
    const markup = renderToStaticMarkup(
      <ProfileSettings pendingDisplayName="Fabien" profileProvisioning="profile-pending" />,
    );

    expect(markup).toContain('data-profile-state="profile-pending"');
    expect(markup).toContain("Profile Pending");
    expect(markup).toContain(">Fabien<");
    expect(markup).toContain("Assigned automatically when Profile services are available.");
    expect(markup).not.toContain("#TG-");
  });

  test("keeps disconnected production settings honest and inert", () => {
    const generalMarkup = renderToStaticMarkup(<SettingsScreen />);

    expect(generalMarkup).toContain("Login startup status unavailable.");
    expect(generalMarkup).toContain("Update state unavailable.");
    expect(generalMarkup).toContain("Show used quota");
    expect(generalMarkup.match(/role="switch"[^>]*disabled=""/g)).toHaveLength(3);
    expect(generalMarkup).toMatch(
      /<button(?=[^>]*data-variant="ghost")(?=[^>]*disabled="")[^>]*><span[^>]*data-slot="update-check-labels"/,
    );
    expect(generalMarkup).toContain("Check now");
    expect(generalMarkup).toMatch(/<button[^>]*disabled=""[^>]*>View on GitHub/);
  });

  test("keeps update actions inside the existing compact Settings rows", () => {
    const markup = renderToStaticMarkup(
      <SettingsScreen
        autoUpdates
        onInstallUpdate={() => undefined}
        onOpenSource={() => undefined}
        updateState={{
          automaticChecksEnabled: true,
          contractVersion: 2,
          currentVersion: "1.3.2",
          onlineFeaturesPaused: false,
          update: {
            status: "available",
            version: "1.4.0",
          },
        }}
      />,
    );

    expect(markup).toContain("Version 1.3.2");
    expect(markup).toContain("Version 1.4.0 is ready.");
    expect(markup).toContain("Install &amp; Relaunch");
    expect(markup).toContain('data-slot="update-settings-group"');
    expect(markup).toContain('data-grouped="true"');
    expect(markup).toMatch(/<button[^>]*>View on GitHub ↗<\/button>/);
    expect(markup).not.toContain('data-slot="update-sheet"');

    const requiredMarkup = renderToStaticMarkup(
      <SettingsScreen
        autoUpdates
        onInstallUpdate={() => undefined}
        updateState={{
          automaticChecksEnabled: true,
          contractVersion: 2,
          currentVersion: "1.3.2",
          onlineFeaturesPaused: true,
          update: {
            status: "available",
            version: "1.4.0",
          },
        }}
      />,
    );
    expect(requiredMarkup).toContain("Version 1.4.0 is required for online features.");

    const failedMarkup = renderToStaticMarkup(
      <SettingsScreen
        autoUpdates
        onOpenLatestDmg={() => undefined}
        onRetryUpdate={() => undefined}
        updateState={{
          automaticChecksEnabled: true,
          contractVersion: 2,
          currentVersion: "1.3.2",
          onlineFeaturesPaused: false,
          update: {
            failure: "signature",
            status: "failed",
            version: "1.4.0",
          },
        }}
      />,
    );
    expect(failedMarkup).toContain("Retry</button>");
    expect(failedMarkup).not.toContain('data-icon-source="Refresh03Icon"');
    expect(failedMarkup).not.toContain('data-slot="circular-progress-icon"');
    expect(failedMarkup).toContain(">Download latest DMG ↗</button>");
  });

  test("shows an immediate loader while the install request crosses the native boundary", () => {
    const markup = renderToStaticMarkup(
      <SettingsScreen
        autoUpdates
        onInstallUpdate={() => undefined}
        updateActionPending
        updateState={{
          automaticChecksEnabled: true,
          contractVersion: 2,
          currentVersion: "1.3.2",
          onlineFeaturesPaused: false,
          update: { status: "available", version: "1.4.0" },
        }}
      />,
    );

    expect(markup).toContain("Starting signed update…");
    expect(markup).toContain("Downloading…");
    expect(markup).toContain('aria-busy="true"');
    expect(markup).toContain('disabled=""');
    expect(markup).toContain('data-icon-source="CircularProgressIcon"');
    expect(markup).toContain('data-state="indeterminate"');
  });

  test("keeps the manual update check geometry stable while it is busy", () => {
    const state = {
      automaticChecksEnabled: true,
      contractVersion: 2 as const,
      currentVersion: "1.3.2",
      onlineFeaturesPaused: false,
      update: { status: "upToDate" as const },
    };
    const idleMarkup = renderToStaticMarkup(
      <SettingsScreen autoUpdates onCheckForUpdates={() => undefined} updateState={state} />,
    );
    const pendingMarkup = renderToStaticMarkup(
      <SettingsScreen
        autoUpdates
        onCheckForUpdates={() => undefined}
        updateActionPending
        updateState={state}
      />,
    );

    for (const markup of [idleMarkup, pendingMarkup]) {
      expect(markup).toContain('data-slot="update-check-labels"');
      expect(markup).toContain("Check now");
      expect(markup).toContain("Checking…");
    }
    expect(pendingMarkup).not.toContain('data-icon-source="CircularProgressIcon"');
  });

  test.each([
    {
      action: "Checking…",
      expectedCenter: "empty",
      expectedState: "indeterminate",
      summary: "Checking the stable channel…",
      update: { status: "checking" } as const,
    },
    {
      action: "Downloading…",
      expectedCenter: "percentage",
      expectedState: "determinate",
      summary: "Downloading signed update · 42%",
      update: { progressPercent: 42, status: "downloading", version: "1.4.0" } as const,
    },
    {
      action: "Relaunching…",
      expectedCenter: "check",
      expectedState: "indeterminate",
      summary: "Installing and relaunching…",
      update: { status: "installing", version: "1.4.0" } as const,
    },
  ])("shows a stable action while $update.status", (preview) => {
    const markup = renderToStaticMarkup(
      <SettingsScreen
        autoUpdates
        onCheckForUpdates={() => undefined}
        onInstallUpdate={() => undefined}
        updateState={{
          automaticChecksEnabled: true,
          contractVersion: 2,
          currentVersion: "1.3.2",
          onlineFeaturesPaused: false,
          update: preview.update,
        }}
      />,
    );

    expect(markup).toContain(preview.summary);
    expect(markup).toContain('aria-live="polite"');
    expect(markup).toContain('data-slot="update-status"');
    expect(markup).toContain(preview.action);
    expect(markup).toContain('aria-busy="true"');
    expect(markup).toMatch(/<button[^>]*data-variant="ghost"[^>]*class="[^"]*h-7[^"]*py-0[^"]*"/);
    if (preview.update.status === "checking") {
      expect(markup).toContain('data-slot="update-check-labels"');
      expect(markup).not.toContain('data-icon-source="CircularProgressIcon"');
    } else {
      expect(markup).toContain('data-icon-source="CircularProgressIcon"');
      expect(markup).toContain(`data-center="${preview.expectedCenter}"`);
      expect(markup).toContain(`data-state="${preview.expectedState}"`);
    }

    if (preview.update.status === "downloading") {
      expect(markup).toContain('data-progress="42"');
      expect(markup).toContain(">42%</text>");
      expect(markup).toContain(">Downloading signed update.</span>");
    } else {
      expect(markup).not.toContain("data-progress=");
      expect(markup).not.toContain("%</text>");
    }
    expect(markup.includes('data-slot="circular-progress-check"')).toBe(
      preview.update.status === "installing",
    );
  });

  test("keeps download progress indeterminate when the native state omits a percentage", () => {
    const markup = renderToStaticMarkup(
      <SettingsScreen
        autoUpdates
        updateState={{
          automaticChecksEnabled: true,
          contractVersion: 2,
          currentVersion: "1.3.2",
          onlineFeaturesPaused: false,
          update: { status: "downloading", version: "1.4.0" },
        }}
      />,
    );

    expect(markup).toContain("Downloading signed update…");
    expect(markup).not.toContain("undefined%");
    expect(markup).toContain('data-state="indeterminate"');
    expect(markup).toContain('data-center="empty"');
  });

  test("keeps manual checks available when automatic checks are off", () => {
    const markup = renderToStaticMarkup(
      <SettingsScreen
        autoUpdates={false}
        onAutoUpdatesChange={() => undefined}
        onCheckForUpdates={() => undefined}
        updateState={{
          automaticChecksEnabled: false,
          contractVersion: 2,
          currentVersion: "1.3.2",
          onlineFeaturesPaused: false,
          update: { status: "idle" },
        }}
      />,
    );

    const automaticSwitch = markup.match(
      /<button[^>]*role="switch"[^>]*aria-label="Check automatically"[^>]*>/,
    )?.[0];
    expect(automaticSwitch).toContain('aria-checked="false"');
    expect(automaticSwitch).not.toContain('disabled=""');
    expect(markup).toMatch(
      /<button(?=[^>]*data-variant="ghost")[^>]*><span[^>]*data-slot="update-check-labels"/,
    );
    expect(markup).toContain("Check now");
  });

  test("names provider controls independently for VoiceOver", () => {
    const markup = renderToStaticMarkup(
      <SettingsScreen
        onCheckProviders={() => undefined}
        providers={providers}
        section="providers"
      />,
    );

    expect(markup).not.toContain('aria-label="Check Codex again"');
    expect(markup).not.toContain('aria-label="Check Claude again"');
    expect(markup).toContain('aria-label="Show Codex and include its quota and usage in totals"');
    expect(markup).toContain('aria-label="Show Claude and include its quota and usage in totals"');
  });

  test("keeps an excluded provider visible and available to enable", () => {
    const markup = renderToStaticMarkup(
      <SettingsScreen
        onCheckProviders={() => undefined}
        onProviderEnabledChange={() => undefined}
        providers={providers}
        savingProviders={["claude"]}
        section="providers"
      />,
    );

    expect(markup).toContain('data-provider-enabled="true"');
    expect(markup).toContain('data-provider-enabled="false"');
    expect(markup).toContain("Claude shows as unavailable in the panel.");
    expect(markup).toContain("Its quota and usage are excluded from totals.");
    expect(markup).toContain(">Excluded<");
    expect(markup).not.toContain("Show and include");
    expect(markup).not.toContain("Connect Claude");
    expect(markup).not.toContain('aria-label="Check Claude again"');
    expect(markup).toMatch(
      /<button(?=[^>]*aria-label="Show Claude and include its quota and usage in totals")(?=[^>]*disabled="")[^>]*>/,
    );
    expect(markup).not.toMatch(
      /<button(?=[^>]*aria-label="Show Codex and include its quota and usage in totals")(?=[^>]*disabled="")[^>]*>/,
    );
  });

  test("renders the provider collection supplied by Rust", () => {
    const markup = renderToStaticMarkup(
      <SettingsScreen providers={[providers[1]]} section="providers" />,
    );

    expect(markup).toContain(">Claude<");
    expect(markup).not.toContain(">Codex<");
    expect(markup.match(/data-slot="provider-connection-card"/g)).toHaveLength(1);
  });
});
