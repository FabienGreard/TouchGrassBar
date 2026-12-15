import { useEffect, useRef, useState } from "react";
import type { CodingProvider, UpdateState } from "@touchgrass/contracts";
import type { DoomerboardRow } from "@touchgrass/ui";

import { usePanelWindowSize } from "@/components/panel/use-panel-window-size";
import { App, type DesktopSurface } from "@/App";
import "@/dev/dev-preview.css";
import { createBrowserSanitizedDesktopStateAdapter } from "@/dev/browser-sanitized-desktop-state-adapter";
import { useMacPreview } from "@/dev/mac-preview";
import { createPreviewProviderAccounts } from "@/dev/preview-provider-accounts";
import { DevPreviewSwitcher } from "@/dev/dev-preview-switcher";
import { applyDevInstanceDocument } from "@/dev/dev-instance-document";
import { currentDevInstance } from "@/dev/dev-instance";
import { RecoveryDialog } from "@/components/dialogs/recovery-dialog";
import { currentProfile, currentDoomerboardRows, myTokenmaxxerRows } from "@/dev/panel-fixtures";
import { resolveDevPreviewScenario, type UpdatePreviewStatus } from "@/dev/preview-scenario";
import { createSanitizedDesktopStateDelivery } from "@/native-state/sanitized-desktop-state-delivery";

if (!("__TAURI_INTERNALS__" in window)) {
  document.documentElement.dataset.desktopPreview = "true";
}

const previewCurrentVersion = "1.3.2";
const previewUpdateVersion = "1.4.0";

function previewUpdateState(
  status: UpdatePreviewStatus,
  automaticChecksEnabled: boolean,
): UpdateState {
  const base = {
    automaticChecksEnabled,
    contractVersion: 2 as const,
    currentVersion: status === "upToDate" ? previewUpdateVersion : previewCurrentVersion,
    onlineFeaturesPaused: false,
  };

  switch (status) {
    case "available":
      return { ...base, update: { status, version: previewUpdateVersion } };
    case "checking":
    case "idle":
    case "upToDate":
      return { ...base, update: { status } };
    case "downloading":
      return {
        ...base,
        update: { progressPercent: 42, status, version: previewUpdateVersion },
      };
    case "failed":
      return {
        ...base,
        update: { failure: "network", status, version: previewUpdateVersion },
      };
    case "installing":
      return { ...base, update: { status, version: previewUpdateVersion } };
  }
}

type ProviderEnablement = Record<CodingProvider, boolean>;

const defaultProviderEnablement: ProviderEnablement = {
  claude: true,
  codex: true,
};
const providerEnablementStorageKey = "touchgrass:dev-provider-enablement:v1";

function isProviderEnablement(value: unknown): value is ProviderEnablement {
  if (typeof value !== "object" || value === null) return false;
  const candidate = value as Record<string, unknown>;
  return typeof candidate.claude === "boolean" && typeof candidate.codex === "boolean";
}

function readProviderEnablement(): ProviderEnablement {
  try {
    const stored = window.sessionStorage.getItem(providerEnablementStorageKey);
    if (stored === null) return { ...defaultProviderEnablement };
    const candidate: unknown = JSON.parse(stored);
    return isProviderEnablement(candidate) ? candidate : { ...defaultProviderEnablement };
  } catch {
    return { ...defaultProviderEnablement };
  }
}

function persistProviderEnablement(providerEnablement: ProviderEnablement) {
  try {
    window.sessionStorage.setItem(providerEnablementStorageKey, JSON.stringify(providerEnablement));
  } catch {
    // The development preview remains usable when storage is unavailable.
  }
}

function DevPreviewApp({ nativeSurface }: { nativeSurface?: DesktopSurface } = {}) {
  usePanelWindowSize(nativeSurface === "panel");
  const surfaceContainerRef = useRef<HTMLDivElement>(null);
  const [demo] = useState(
    () => !nativeSurface && new URLSearchParams(window.location.search).get("demo") === "macs",
  );
  const preview = useMacPreview();
  const [providerAccounts] = useState(createPreviewProviderAccounts);
  const [initialScenario] = useState(() =>
    resolveDevPreviewScenario(
      nativeSurface
        ? `?fixture=current&syncStatus=synced&window=${nativeSurface}`
        : window.location.search,
    ),
  );
  const scenario = demo
    ? resolveDevPreviewScenario(
        `?window=${preview.newMac ? "onboarding" : "settings"}&providerState=detected&onboardingStep=profile`,
      )
    : initialScenario;
  const [devInstance] = useState(currentDevInstance);
  const [autoUpdates, setAutoUpdates] = useState(true);
  const [launchAtLogin, setLaunchAtLogin] = useState(false);
  const [updateStatus, setUpdateStatus] = useState<UpdatePreviewStatus>(scenario.updateStatus);
  const [providerEnabled, setProviderEnabled] = useState<Record<CodingProvider, boolean>>(() => ({
    ...(demo ? defaultProviderEnablement : readProviderEnablement()),
    ...(scenario.surface === "settings" ? { claude: scenario.settingsProviderEnabled } : {}),
  }));
  const [recoveryOpen, setRecoveryOpen] = useState(false);
  const [friendRows, setFriendRows] = useState<readonly DoomerboardRow[]>(myTokenmaxxerRows);
  const [profile, setProfile] = useState({
    displayName: "Fabien",
    recoveryKeySuffix: "K9m",
    touchGrassId: "#TG-7K4P9D",
  });
  const [stateDelivery] = useState(() =>
    createSanitizedDesktopStateDelivery(
      createBrowserSanitizedDesktopStateAdapter(
        scenario.fixture,
        () => new Date(),
        providerEnabled,
        scenario.syncStatus,
      ),
    ),
  );

  useEffect(() => {
    if (!demo) persistProviderEnablement(providerEnabled);
  }, [providerEnabled, demo]);

  useEffect(() => {
    if (devInstance) {
      applyDevInstanceDocument(devInstance, scenario.surface);
    }
  }, [devInstance, scenario.surface]);
  const hasCurrentPanelPresentation =
    scenario.fixture === "current" ||
    scenario.fixture === "single-bar" ||
    scenario.fixture === "update";
  const updateState = previewUpdateState(updateStatus, autoUpdates);
  const panelPresentation = {
    nativeGlass: nativeSurface === "panel",
    doomerboardLoading: scenario.doomerboardStatus === "loading",
    onUpdate: () => setUpdateStatus("downloading"),
    updateState,
    ...(hasCurrentPanelPresentation
      ? {
          currentProfile,
          doomerboardRows: currentDoomerboardRows,
          onRemoveFriend: async (touchGrassId: string) => {
            setFriendRows((rows) => {
              const remaining = rows.filter(
                (row) => row.touchGrassId.replace(/^#/, "") !== touchGrassId,
              );
              return remaining.every((row) => row.touchGrassId === currentProfile.touchGrassId)
                ? []
                : remaining.map((row, index) => Object.assign({}, row, { rank: index + 1 }));
            });
            return true;
          },
          tokenmaxxerRows: friendRows,
        }
      : {}),
  };

  let surface;
  switch (scenario.surface) {
    case "onboarding":
      surface = (
        <App
          hasNativeRuntime={false}
          onboarding={{
            appVersion: previewCurrentVersion,
            initialDisplayName: "Fabien",
            initialStep: scenario.onboarding.initialStep,
            onCheckProvider: () => undefined,
            onFinish: demo ? () => window.location.reload() : () => undefined,
            onStartRecovery: () => setRecoveryOpen(true),
            providers: [
              {
                displayName: "Codex",
                provider: "codex",
                state: scenario.onboarding.codexState,
              },
              {
                displayName: "Claude",
                provider: "claude",
                state: scenario.onboarding.providerState,
              },
            ],
            setupState: scenario.onboarding.setupState,
          }}
          surface="onboarding"
        />
      );
      break;
    case "settings":
      surface = (
        <App
          hasNativeRuntime={false}
          settings={{
            autoUpdates,
            launchAtLogin,
            launchAtLoginRequiresApproval: scenario.settingsLoginApprovalRequired,
            onOpenLoginItemsSettings: () => false,
            onAutoUpdatesChange: setAutoUpdates,
            onCheckProviders: () => undefined,
            onCheckForUpdates: () => setUpdateStatus("checking"),
            onInstallUpdate: () => setUpdateStatus("downloading"),
            onLaunchAtLoginChange: setLaunchAtLogin,
            onOpenLatestDmg: () => undefined,
            onOpenSource: () => undefined,
            onProviderEnabledChange: (provider, enabled) =>
              setProviderEnabled((current) => ({
                ...current,
                [provider]: enabled,
              })),
            onProfileDisplayNameChange: (displayName) =>
              setProfile((current) => ({ ...current, displayName })),
            onStartRecovery: () => setRecoveryOpen(true),
            onRetryUpdate: () => setUpdateStatus("downloading"),
            pendingDisplayName: profile.displayName,
            ...(demo ? preview.settings : {}),
            providerAccounts,
            profile:
              scenario.settingsProfileState === "profile-pending"
                ? null
                : demo
                  ? { ...profile, ...preview.profile }
                  : profile,
            profileProvisioning:
              scenario.settingsProfileState === "profile-pending" ? "profile-pending" : "ready",
            providers: [
              {
                displayName: "Codex",
                enabled: providerEnabled.codex,
                provider: "codex",
                state: "detected",
              },
              {
                displayName: "Claude",
                enabled: providerEnabled.claude,
                provider: "claude",
                state: scenario.settingsProviderState,
              },
            ],
            updateState,
          }}
          surface="settings"
        />
      );
      break;
    case "panel":
      surface = (
        <App
          hasNativeRuntime={false}
          panelPresentation={panelPresentation}
          stateDelivery={stateDelivery}
          surface="panel"
        />
      );
      break;
  }

  const recoveryPortalContainer = recoveryOpen
    ? (surfaceContainerRef.current?.querySelector<HTMLElement>('[data-slot="native-window"]') ??
      null)
    : null;

  return (
    <>
      <div
        ref={surfaceContainerRef}
        data-mac-preview={demo ? scenario.surface : undefined}
        className={demo ? "w-full max-w-[760px]" : undefined}
      >
        {demo ? preview.toolbar : null}
        {surface}
      </div>
      <RecoveryDialog
        currentId={demo && !preview.newMac ? preview.profile.touchGrassId : undefined}
        onOpenChange={setRecoveryOpen}
        onConnect={demo && preview.newMac ? preview.onConnect : undefined}
        onRecover={demo ? preview.onRecover : () => false}
        open={recoveryOpen}
        portalContainer={recoveryPortalContainer}
      />
      {!nativeSurface && !demo && (
        <DevPreviewSwitcher
          activeDoomerboardStatus={scenario.doomerboardStatus}
          activeFixture={scenario.fixture}
          activeSurface={scenario.surface}
          activeSyncStatus={scenario.syncStatus}
          activeUpdateStatus={updateStatus}
          devInstance={devInstance}
          onboardingCodexPreviewState={
            scenario.surface === "onboarding" ? scenario.onboarding.codexState : undefined
          }
          onboardingProviderPreviewState={
            scenario.surface === "onboarding" ? scenario.onboarding.providerState : undefined
          }
          onboardingStep={
            scenario.surface === "onboarding" ? scenario.onboarding.initialStep : undefined
          }
          settingsProviderPreviewState={
            scenario.surface === "settings" ? scenario.settingsProviderState : undefined
          }
          settingsProviderEnabled={
            scenario.surface === "settings" ? providerEnabled.claude : undefined
          }
        />
      )}
    </>
  );
}

export { DevPreviewApp };
