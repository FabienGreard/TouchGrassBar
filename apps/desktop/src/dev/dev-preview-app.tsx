import { useEffect, useMemo, useRef, useState } from "react";
import type { CodingProvider, UpdateState } from "@touchgrass/contracts";
import { Button, type DoomerboardRow } from "@touchgrass/ui";

import { usePanelWindowSize } from "@/components/panel/use-panel-window-size";
import { App, type DesktopSurface } from "@/App";
import "@/dev/dev-preview.css";
import { createBrowserSanitizedDesktopStateAdapter } from "@/dev/browser-sanitized-desktop-state-adapter";
import { useMacPreview } from "@/dev/mac-preview";
import { usePreviewAccounts } from "@/dev/preview-folder";
import { DevPreviewSwitcher } from "@/dev/dev-preview-switcher";
import { applyDevInstanceDocument } from "@/dev/dev-instance-document";
import { currentDevInstance } from "@/dev/dev-instance";
import { RecoveryDialog } from "@/components/dialogs/recovery-dialog";
import { currentProfile, previewDoomerboardRows, myTokenmaxxerRows } from "@/dev/panel-fixtures";
import { previewComputerRows, previewComputerUsage } from "@/dev/preview-computers";
import { resolveDevPreviewScenario, type UpdatePreviewStatus } from "@/dev/preview-scenario";
import type { DoomerboardQuery } from "@/native-state/doomerboard-query";
import { setQuotaDisplay, useQuotaDisplay } from "@/native-state/quota-display";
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

function usePreviewFriends() {
  const [friendRows, setFriendRows] = useState<readonly DoomerboardRow[]>(myTokenmaxxerRows);
  async function onRemoveFriend(touchGrassId: string) {
    setFriendRows((rows) => {
      const remaining = rows.filter((row) => row.touchGrassId.replace(/^#/, "") !== touchGrassId);
      return remaining.every((row) => row.touchGrassId === currentProfile.touchGrassId)
        ? []
        : remaining.map((row, index) => Object.assign({}, row, { rank: index + 1 }));
    });
    return true;
  }
  return { friendRows, onRemoveFriend };
}

function DevPreviewApp({ nativeSurface }: { nativeSurface?: DesktopSurface } = {}) {
  usePanelWindowSize(nativeSurface === "panel");
  const surfaceContainerRef = useRef<HTMLDivElement>(null);
  const [demo] = useState(
    () => !nativeSurface && new URLSearchParams(window.location.search).get("demo") === "macs",
  );
  const { accountAdapter, folderDialog, resetAccounts } = usePreviewAccounts();
  const [scenario, setScenario] = useState(() =>
    resolveDevPreviewScenario(
      nativeSurface
        ? `?fixture=current&syncStatus=synced&window=${nativeSurface}`
        : demo
          ? "?window=settings&fixture=current&providerState=detected&syncStatus=synced"
          : window.location.search,
    ),
  );
  const preview = useMacPreview(scenario.surface, demo, resetAccounts);
  const onboardingStep = preview.secondMac ? "profile" : scenario.onboarding.initialStep;
  const setupState = preview.secondMac ? "required" : scenario.onboarding.setupState;
  const [devInstance] = useState(currentDevInstance);
  const [autoUpdates, setAutoUpdates] = useState(true);
  const [launchAtLogin, setLaunchAtLogin] = useState(false);
  const quotaDisplay = useQuotaDisplay();
  const [updateStatus, setUpdateStatus] = useState<UpdatePreviewStatus>(scenario.updateStatus);
  const [providerEnabled, setProviderEnabled] = useState<Record<CodingProvider, boolean>>(() => ({
    ...readProviderEnablement(),
    ...(scenario.surface === "settings" ? { claude: scenario.settingsProviderEnabled } : {}),
  }));
  const [recoveryOpen, setRecoveryOpen] = useState(false);
  const { friendRows, onRemoveFriend } = usePreviewFriends();
  const [displayName, setDisplayName] = useState("Fabien");
  // Account names and selections can change while the panel is closed.
  const panelAccounts = preview.surface === "panel" ? accountAdapter : undefined;
  const stateDelivery = useMemo(() => {
    const port = createBrowserSanitizedDesktopStateAdapter(
      scenario.fixture,
      () => new Date(),
      providerEnabled,
      scenario.syncStatus,
      panelAccounts,
    );
    return createSanitizedDesktopStateDelivery(port, port.initialSnapshot);
  }, [scenario.fixture, scenario.syncStatus, providerEnabled, panelAccounts]);

  function selectPanelState(search: string) {
    const next = resolveDevPreviewScenario(search);
    setScenario(next);
    setUpdateStatus(next.updateStatus);
  }

  useEffect(() => {
    if (nativeSurface || preview.surface !== "panel") return;
    const onPopState = () => selectPanelState(window.location.search);
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, [nativeSurface, preview.surface]);

  useEffect(() => {
    persistProviderEnablement(providerEnabled);
  }, [providerEnabled]);

  useEffect(() => {
    if (devInstance) {
      applyDevInstanceDocument(devInstance, preview.surface);
    }
  }, [devInstance, preview.surface]);
  const hasCurrentPanelPresentation =
    scenario.fixture === "current" ||
    scenario.fixture === "single-bar" ||
    scenario.fixture === "update";
  const updateState = previewUpdateState(updateStatus, autoUpdates);
  const panelPresentation = {
    accountActions: accountAdapter,
    onSettings: preview.showSettings,
    nativeGlass: nativeSurface === "panel",
    loadingProviderEnabled: providerEnabled,
    doomerboardLoading: scenario.doomerboardStatus === "loading",
    onUpdate: () => setUpdateStatus("downloading"),
    updateState,
    ...(hasCurrentPanelPresentation
      ? {
          currentProfile,
          computerUsage: scenario.connectedComputers === 2 ? previewComputerUsage : undefined,
          doomerboardRows: (selection: DoomerboardQuery) => {
            if (scenario.connectedComputers === 2)
              return previewComputerRows(selection, friendRows);
            return selection.audience === "mine" ? friendRows : previewDoomerboardRows(selection);
          },
          onRemoveFriend,
        }
      : {}),
  };

  let surface;
  switch (preview.surface) {
    case "onboarding":
      surface = (
        <App
          hasNativeRuntime={false}
          onboarding={{
            appVersion: previewCurrentVersion,
            initialDisplayName: "Fabien",
            initialStep: onboardingStep,
            onCheckProvider: () => undefined,
            onFinish: preview.secondMac ? preview.showProfile : () => undefined,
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
            setupState,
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
            onProfileDisplayNameChange: setDisplayName,
            onShowUsedQuotaChange: (used) => setQuotaDisplay(used ? "used" : "remaining"),
            showUsedQuota: quotaDisplay === "used",
            onStartRecovery: () => setRecoveryOpen(true),
            onRetryUpdate: () => setUpdateStatus("downloading"),
            pendingDisplayName: displayName,
            ...preview.settings,
            accountAdapter,
            profile:
              scenario.settingsProfileState === "profile-pending"
                ? null
                : { displayName, ...preview.profile },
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
      <div ref={surfaceContainerRef}>
        {!nativeSurface && preview.surface !== "panel" ? (
          <div className="preview-guide" data-dev-only="sample-controls">
            <strong>Sample data</strong>
            <span className="min-w-0 flex-1">
              {preview.surface === "onboarding" ? (
                <>
                  TouchGrass ID <code>{preview.profile.touchGrassId}</code>
                </>
              ) : (
                "Changes stay in this preview."
              )}
            </span>
            {preview.surface === "onboarding" ? (
              <Button size="quiet" type="button" onClick={preview.showProfile}>
                Back to Settings
              </Button>
            ) : preview.settings.section === "profile" ? (
              <Button size="quiet" type="button" onClick={preview.openSecondMac}>
                Open second computer
              </Button>
            ) : null}
            <Button
              size="quiet"
              variant="ghost"
              type="button"
              onClick={() => {
                persistProviderEnablement(defaultProviderEnablement);
                window.location.reload();
              }}
            >
              Reset preview
            </Button>
          </div>
        ) : null}
        {surface}
      </div>
      {folderDialog}
      <RecoveryDialog
        currentId={preview.surface === "settings" ? preview.profile.touchGrassId : undefined}
        onOpenChange={setRecoveryOpen}
        onConnect={
          preview.surface === "onboarding" && setupState === "required"
            ? preview.onConnect
            : undefined
        }
        onRecover={preview.onRecover}
        open={recoveryOpen}
        portalContainer={recoveryPortalContainer}
      />
      {!nativeSurface && (
        <DevPreviewSwitcher
          activeDoomerboardStatus={scenario.doomerboardStatus}
          activeFixture={scenario.fixture}
          activeSurface={preview.surface}
          activeSyncStatus={scenario.syncStatus}
          activeUpdateStatus={updateStatus}
          devInstance={devInstance}
          onPanelStateChange={(search) => {
            if (search !== window.location.search) window.history.pushState(null, "", search);
            selectPanelState(search);
          }}
          onShowPanel={preview.surface === "settings" ? preview.showPanel : undefined}
          onShowSettings={
            preview.secondMac
              ? preview.showProfile
              : preview.surface === "panel"
                ? preview.showSettings
                : undefined
          }
          onShowOnboarding={
            preview.surface === "settings" && preview.settings.section === "profile"
              ? preview.openSecondMac
              : undefined
          }
          onboardingCodexPreviewState={
            preview.surface === "onboarding" ? scenario.onboarding.codexState : undefined
          }
          onboardingProviderPreviewState={
            preview.surface === "onboarding" ? scenario.onboarding.providerState : undefined
          }
          onboardingStep={preview.surface === "onboarding" ? onboardingStep : undefined}
          settingsProviderPreviewState={
            preview.surface === "settings" ? scenario.settingsProviderState : undefined
          }
          settingsProviderEnabled={
            preview.surface === "settings" ? providerEnabled.claude : undefined
          }
        />
      )}
    </>
  );
}

export { DevPreviewApp };
