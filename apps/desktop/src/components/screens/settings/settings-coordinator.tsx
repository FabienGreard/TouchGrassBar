import { useEffect, useState, useSyncExternalStore } from "react";

import { settingsProviderAccessPresentations } from "@/components/provider-access/presentation";
import { createNativeWindowKeyboardHandler } from "@/components/screens/native-window-keyboard";
import { RecoveryDialog } from "@/components/dialogs/recovery-dialog";
import { bindRecoveryKeyClearEvents } from "@/components/screens/settings/recovery-key-input";
import { SettingsScreen } from "@/components/screens/settings/settings-screen";
import { setQuotaDisplay, useQuotaDisplay } from "@/native-state/quota-display";
import { createSettingsDelivery } from "@/native-state/settings-delivery";
import { createTauriSettingsAdapter } from "@/native-state/tauri-settings-adapter";
import { createTauriUpdateAdapter } from "@/native-state/tauri-update-adapter";
import { createUpdateDelivery } from "@/native-state/update-delivery";

type SettingsDelivery = ReturnType<typeof createSettingsDelivery>;

function SettingsCoordinator({
  delivery: suppliedDelivery,
}: {
  delivery?: SettingsDelivery | undefined;
}) {
  const [delivery] = useState(
    () => suppliedDelivery ?? createSettingsDelivery(createTauriSettingsAdapter()),
  );
  const [updates] = useState(() => createUpdateDelivery(createTauriUpdateAdapter()));
  const view = useSyncExternalStore(delivery.subscribe, delivery.getSnapshot, delivery.getSnapshot);
  const updateView = useSyncExternalStore(
    updates.subscribe,
    updates.getSnapshot,
    updates.getSnapshot,
  );
  const quotaDisplay = useQuotaDisplay();
  const [checkingProviders, setCheckingProviders] = useState(false);
  const [recoveryOpen, setRecoveryOpen] = useState(false);

  useEffect(() => {
    let disposed = false;
    let stop: () => void = () => undefined;
    void delivery.activate().then((unsubscribe) => {
      if (disposed) unsubscribe();
      else stop = unsubscribe;
    });
    return () => {
      disposed = true;
      stop();
      void delivery.hideRecoveryKey();
    };
  }, [delivery]);

  useEffect(() => {
    let disposed = false;
    let stop: () => void = () => undefined;
    void updates.activate().then((unsubscribe) => {
      if (disposed) unsubscribe();
      else stop = unsubscribe;
    });
    return () => {
      disposed = true;
      stop();
    };
  }, [updates]);

  useEffect(
    () =>
      bindRecoveryKeyClearEvents(window, () => {
        void delivery.hideRecoveryKey();
      }),
    [delivery],
  );

  useEffect(() => {
    const refresh = () => void delivery.refreshOnFocus();
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [delivery]);

  useEffect(() => {
    const handler = createNativeWindowKeyboardHandler({
      enabled: !recoveryOpen,
      hide: () => void delivery.hide(),
    });
    window.addEventListener("keydown", handler);
    return () => window.removeEventListener("keydown", handler);
  }, [delivery, recoveryOpen]);

  const state = view.snapshot;
  const launchAtLogin =
    state?.launchAtLogin.availability === "available"
      ? state.launchAtLogin.enabled
      : state?.launchAtLogin.availability === "requiresApproval"
        ? false
        : null;
  const providers = state?.providers;
  const profile =
    state?.profileProvisioning === "ready" &&
    typeof state.displayName === "string" &&
    typeof state.touchGrassId === "string"
      ? {
          access: {
            macs: view.profileMacs,
            hideCode: delivery.hideRecoveryKey,
            createPairingCode: delivery.createPairingCode,
            pairingCode: view.pairingCode,
            forgetMac: delivery.forgetMac,
            refreshMacs: delivery.refreshMacs,
            replaceRecoveryKey: delivery.replaceRecoveryKey,
          },
          displayName: state.displayName,
          recoveryKeySuffix: state.recoveryKeySuffix ?? null,
          touchGrassId: state.touchGrassId,
        }
      : null;

  return (
    <>
      <SettingsScreen
        autoUpdates={
          updateView.state === null || updateView.state.update.status === "unavailable"
            ? null
            : updateView.state.automaticChecksEnabled
        }
        busyProviders={checkingProviders}
        launchAtLogin={launchAtLogin}
        launchAtLoginRequiresApproval={state?.launchAtLogin.availability === "requiresApproval"}
        launchAtLoginSaving={view.savingLaunchAtLogin}
        onOpenLoginItemsSettings={() => delivery.openLoginItemsSettings()}
        onCheckProviders={() => {
          setCheckingProviders(true);
          void delivery.read().finally(() => setCheckingProviders(false));
        }}
        onCheckForUpdates={() => {
          void updates.check();
        }}
        onAutoUpdatesChange={(enabled) => {
          void updates.setAutomaticChecks(enabled);
        }}
        onInstallUpdate={() => {
          void updates.install();
        }}
        onLaunchAtLoginChange={(enabled) => {
          void delivery.setLaunchAtLogin(enabled);
        }}
        onOpenLatestDmg={() => {
          void updates.openLatestDmg();
        }}
        onOpenSource={() => {
          void updates.openSource();
        }}
        onProfileDisplayNameChange={(displayName) => delivery.updateDisplayName(displayName)}
        onProviderEnabledChange={(provider, enabled) => {
          void delivery.setProviderEnabled(provider, enabled);
        }}
        onShowUsedQuotaChange={(used) => setQuotaDisplay(used ? "used" : "remaining")}
        onHideRecoveryKey={() => {
          void delivery.hideRecoveryKey();
        }}
        onRevealRecoveryKey={() => {
          void delivery.revealRecoveryKey();
        }}
        onStartRecovery={() => {
          void delivery.hideRecoveryKey();
          setRecoveryOpen(true);
        }}
        onSectionChange={delivery.selectSection}
        onRetryUpdate={() => {
          void updates.retry();
        }}
        pendingDisplayName={state?.displayName}
        profile={profile}
        profileProvisioning={state?.profileProvisioning}
        providers={settingsProviderAccessPresentations(providers)}
        recoveryFailed={view.recoveryFailed}
        recoveryKey={view.recoveryKey}
        revealingRecoveryKey={view.revealingRecoveryKey}
        section={state?.section}
        showUsedQuota={quotaDisplay === "used"}
        savingProviders={view.savingProviders}
        updateActionPending={updateView.pendingAction !== null}
        updateState={updateView.state}
      />
      <RecoveryDialog
        currentId={profile?.touchGrassId}
        onOpenChange={setRecoveryOpen}
        onRecover={(credentials) => delivery.recoverProfile(credentials)}
        open={recoveryOpen}
      />
    </>
  );
}

export { SettingsCoordinator };
export type { SettingsDelivery };
