import {
  settingsNavigationRequestSchema,
  settingsStateSchema,
  type CodingProvider,
  type SettingsSection,
  type SettingsState,
  type TrustedMac,
} from "@touchgrass/contracts";

import type { ProfileRecoveryCredentials } from "@/components/dialogs/recovery-dialog";

type SettingsPortFaultCode =
  | "display-name-update-unavailable"
  | "launch-at-login-unavailable"
  | "login-items-settings-unavailable"
  | "mac-settings-unavailable"
  | "navigation-stream-unavailable"
  | "profile-macs-unavailable"
  | "profile-recovery-unavailable"
  | "provider-setting-unavailable"
  | "recovery-clear-stream-unavailable"
  | "recovery-key-unavailable"
  | "settings-section-unavailable"
  | "settings-state-unavailable"
  | "surface-unavailable";

type SettingsPortOutcome<Value> =
  | { ok: true; value: Value }
  | { fault: { code: SettingsPortFaultCode }; ok: false };

type SettingsPort = {
  createPairingCode: () => Promise<SettingsPortOutcome<string>>;
  hide: () => Promise<SettingsPortOutcome<void>>;
  listProfileMacs: () => Promise<SettingsPortOutcome<readonly TrustedMac[]>>;
  openLoginItemsSettings: () => Promise<SettingsPortOutcome<void>>;
  read: () => Promise<SettingsPortOutcome<unknown>>;
  recoverProfile: (credentials: ProfileRecoveryCredentials) => Promise<SettingsPortOutcome<void>>;
  replaceRecoveryKey: () => Promise<SettingsPortOutcome<unknown>>;
  revokeProfileMac: (generation: number) => Promise<SettingsPortOutcome<unknown>>;
  revealRecoveryKey: () => Promise<SettingsPortOutcome<string>>;
  selectSection: (section: SettingsSection) => Promise<SettingsPortOutcome<void>>;
  setLaunchAtLogin: (enabled: boolean) => Promise<SettingsPortOutcome<unknown>>;
  updateDisplayName: (displayName: string) => Promise<SettingsPortOutcome<unknown>>;
  setProviderEnabled: (
    provider: CodingProvider,
    enabled: boolean,
  ) => Promise<SettingsPortOutcome<unknown>>;
  subscribeNavigation: (
    receive: (payload: unknown) => void,
  ) => Promise<SettingsPortOutcome<() => void>>;
  subscribeRecoveryClear: (receive: () => void) => Promise<SettingsPortOutcome<() => void>>;
};

type SettingsDeliverySnapshot = {
  pairingCode: string | null;
  phase: "degraded" | "loading" | "ready";
  profileMacs: readonly TrustedMac[] | null | undefined;
  recoveryFailed: boolean;
  recoveryKey: string | null;
  revealingRecoveryKey: boolean;
  savingLaunchAtLogin: boolean;
  savingProviders: readonly CodingProvider[];
  snapshot: SettingsState | null;
};

function createSettingsDelivery(port: SettingsPort) {
  let activationRevision = 0;
  let current: SettingsDeliverySnapshot = {
    pairingCode: null,
    phase: "loading",
    profileMacs: undefined,
    recoveryFailed: false,
    recoveryKey: null,
    revealingRecoveryKey: false,
    savingLaunchAtLogin: false,
    savingProviders: [],
    snapshot: null,
  };
  let readInFlight: Promise<void> | null = null;
  let recoveryClearAvailable = false;
  let recoveryInFlight: Promise<boolean> | null = null;
  let macListRevision = 0;
  let changingKey = false;
  let keyNeedsVerification = false;
  let keyRevision = 0;
  let revealInFlight: Promise<boolean> | null = null;
  let recoveryRevision = 0;
  let saveInFlight: Promise<boolean> | null = null;
  let displayNameSaveInFlight: Promise<boolean> | null = null;
  let optimisticDisplayName: string | null = null;
  let providerConfirmationRevision = 0;
  const providerConfirmationRevisions = new Map<CodingProvider, number>();
  const providerSavesInFlight = new Map<CodingProvider, Promise<boolean>>();
  let sectionSelection = Promise.resolve(true);
  let sectionRevision = 0;
  let selectedSection: SettingsSection | null = null;
  const listeners = new Set<() => void>();

  const publish = (next: SettingsDeliverySnapshot) => {
    current = next;
    for (const listener of listeners) listener();
  };

  const clearRecoveryKey = () => {
    recoveryRevision += 1;
    if (
      current.pairingCode !== null ||
      current.recoveryKey !== null ||
      current.revealingRecoveryKey
    ) {
      publish({
        ...current,
        pairingCode: null,
        recoveryKey: null,
        revealingRecoveryKey: false,
      });
    }
  };

  const invalidateKey = (profileMacs: readonly TrustedMac[] | null) => {
    keyNeedsVerification = true;
    if (current.recoveryKey !== null || current.revealingRecoveryKey) clearRecoveryKey();
    publish({
      ...current,
      profileMacs,
      snapshot: current.snapshot && { ...current.snapshot, recoveryKeySuffix: null },
    });
  };

  const refreshMacs = async () => {
    const revision = ++macListRevision;
    if (current.snapshot?.section !== "profile" || current.snapshot.profileProvisioning !== "ready")
      return;
    if (!(await sectionSelection) || revision !== macListRevision) return;
    const outcome = await port.listProfileMacs();
    if (revision !== macListRevision) return;
    const profileMacs = outcome.ok ? outcome.value : null;
    const thisMac = profileMacs?.find((mac) => mac.current);
    if (thisMac && !thisMac.hasCurrentKey) return invalidateKey(profileMacs);
    if (thisMac?.hasCurrentKey && !changingKey) {
      // Listing Macs can restore a key after an interrupted replacement.
      const state = await port.read();
      if (revision !== macListRevision) return;
      const parsed = state.ok && settingsStateSchema.safeParse(state.value);
      if (parsed && parsed.success && parsed.data.touchGrassId === current.snapshot.touchGrassId) {
        const recoveryKeySuffix = recoveryClearAvailable ? parsed.data.recoveryKeySuffix : null;
        keyNeedsVerification = !recoveryKeySuffix;
        if (recoveryKeySuffix !== current.snapshot.recoveryKeySuffix) {
          keyRevision += 1;
          clearRecoveryKey();
          publish({ ...current, snapshot: { ...current.snapshot, recoveryKeySuffix } });
        }
      }
    }
    publish({ ...current, profileMacs });
  };

  const accept = (
    value: unknown,
    savingLaunchAtLogin = false,
    observedProviderRevision = providerConfirmationRevision,
  ) => {
    const parsed = settingsStateSchema.safeParse(value);
    if (!parsed.success) {
      publish({ ...current, phase: "degraded", savingLaunchAtLogin });
      return false;
    }
    const section = selectedSection ?? parsed.data.section;
    selectedSection = section;
    const providers = parsed.data.providers.map((provider) => {
      const confirmationRevision = providerConfirmationRevisions.get(provider.provider) ?? 0;
      if (confirmationRevision <= observedProviderRevision) return provider;
      const lastConfirmed = current.snapshot?.providers.find(
        (item) => item.provider === provider.provider,
      );
      return lastConfirmed === undefined
        ? provider
        : { ...provider, enabled: lastConfirmed.enabled };
    });
    const snapshot = {
      ...parsed.data,
      ...(optimisticDisplayName === null ? {} : { displayName: optimisticDisplayName }),
      providers,
      recoveryKeySuffix:
        recoveryClearAvailable && !keyNeedsVerification ? parsed.data.recoveryKeySuffix : null,
      section,
    };
    const previousRecoveryContext =
      current.snapshot?.profileProvisioning === "ready"
        ? [current.snapshot.touchGrassId, current.snapshot.recoveryKeySuffix].join(":")
        : null;
    const nextRecoveryContext =
      snapshot.profileProvisioning === "ready"
        ? [snapshot.touchGrassId, snapshot.recoveryKeySuffix].join(":")
        : null;
    const profileChanged = previousRecoveryContext !== nextRecoveryContext;
    if (current.snapshot !== null && profileChanged) {
      macListRevision += 1;
      clearRecoveryKey();
    }
    publish({
      phase: "ready",
      profileMacs: profileChanged ? undefined : current.profileMacs,
      pairingCode: current.pairingCode,
      recoveryFailed: current.recoveryFailed,
      recoveryKey: current.recoveryKey,
      revealingRecoveryKey: current.revealingRecoveryKey,
      savingLaunchAtLogin,
      savingProviders: current.savingProviders,
      snapshot,
    });
    return true;
  };

  const publishDisplayName = (displayName: SettingsState["displayName"]) => {
    if (current.snapshot === null) return;
    const snapshot = { ...current.snapshot };
    if (displayName === undefined) {
      delete snapshot.displayName;
    } else {
      snapshot.displayName = displayName;
    }
    publish({ ...current, snapshot });
  };

  const read = () => {
    if (recoveryInFlight !== null) return recoveryInFlight.then(() => undefined);
    if (readInFlight !== null) return readInFlight;
    if (changingKey) return Promise.resolve();
    const observedProviderRevision = providerConfirmationRevision;
    const observedKeyRevision = keyRevision;
    readInFlight = (async () => {
      const outcome = await port.read();
      // A replacement may have started or finished during this read.
      if (!changingKey && observedKeyRevision === keyRevision) {
        if (!outcome.ok) {
          publish({ ...current, phase: "degraded", savingLaunchAtLogin: false });
        } else if (accept(outcome.value, false, observedProviderRevision)) {
          void refreshMacs();
        }
      }
    })().finally(() => {
      readInFlight = null;
    });
    return readInFlight;
  };

  const changeKey = async (command: () => Promise<SettingsPortOutcome<unknown>>) => {
    if (changingKey || recoveryInFlight !== null || current.snapshot?.section !== "profile")
      return false;
    changingKey = true;
    macListRevision += 1;
    clearRecoveryKey();
    let confirmed = false;
    try {
      const outcome = await command();
      if (!outcome.ok) return false;
      keyNeedsVerification = false;
      confirmed = accept(outcome.value);
      if (!confirmed) return false;
      await refreshMacs();
      return true;
    } finally {
      changingKey = false;
      keyRevision += 1;
      if (!confirmed) {
        // The server can replace the key before the response reaches this Mac.
        macListRevision += 1;
        invalidateKey(null);
      }
    }
  };

  const receiveNavigation = (payload: unknown) => {
    const request = settingsNavigationRequestSchema.safeParse(payload);
    if (!request.success) return;
    sectionRevision += 1;
    selectedSection = request.data.section;
    if (request.data.section !== "profile") {
      macListRevision += 1;
      clearRecoveryKey();
    }
    sectionSelection = Promise.resolve(true);
    if (current.snapshot !== null) {
      publish({
        ...current,
        snapshot: { ...current.snapshot, section: request.data.section },
      });
    }
    void read();
  };

  return {
    async activate() {
      const revision = ++activationRevision;
      const [navigation, recoveryClear] = await Promise.all([
        port.subscribeNavigation(receiveNavigation),
        port.subscribeRecoveryClear(clearRecoveryKey),
      ]);
      const stopSubscriptions = () => {
        if (navigation.ok) navigation.value();
        if (recoveryClear.ok) recoveryClear.value();
      };
      if (revision !== activationRevision) {
        stopSubscriptions();
        return () => undefined;
      }
      recoveryClearAvailable = recoveryClear.ok;
      await read();
      if (revision !== activationRevision) {
        stopSubscriptions();
        return () => undefined;
      }
      if (!recoveryClearAvailable) {
        publish({ ...current, phase: "degraded" });
      }
      return () => {
        if (revision === activationRevision) {
          activationRevision += 1;
          recoveryClearAvailable = false;
          macListRevision += 1;
          clearRecoveryKey();
        }
        stopSubscriptions();
      };
    },
    getSnapshot: () => current,
    refreshMacs() {
      clearRecoveryKey();
      return refreshMacs();
    },
    forgetMac(generation: number) {
      if (!current.profileMacs?.some((mac) => mac.generation === generation && !mac.current)) {
        return Promise.resolve(false);
      }
      return changeKey(() => port.revokeProfileMac(generation));
    },
    replaceRecoveryKey: () => changeKey(port.replaceRecoveryKey),
    hide: async () => {
      clearRecoveryKey();
      await port.hide();
    },
    async hideRecoveryKey() {
      clearRecoveryKey();
      return true;
    },
    read,
    async createPairingCode() {
      if (
        selectedSection !== "profile" ||
        !recoveryClearAvailable ||
        changingKey ||
        recoveryInFlight
      )
        return false;
      clearRecoveryKey();
      const revision = recoveryRevision;
      if (!(await sectionSelection) || revision !== recoveryRevision) return false;
      const result = await port.createPairingCode();
      if (!result.ok || revision !== recoveryRevision || selectedSection !== "profile")
        return false;
      publish({ ...current, pairingCode: result.value });
      return true;
    },
    recoverProfile(credentials: ProfileRecoveryCredentials) {
      if (changingKey) return Promise.resolve(false);
      if (recoveryInFlight !== null) return recoveryInFlight;
      clearRecoveryKey();
      publish({ ...current, recoveryFailed: false });
      recoveryInFlight = (async () => {
        await Promise.all([readInFlight, displayNameSaveInFlight, saveInFlight]);
        const recovered = await port.recoverProfile(credentials);
        if (!recovered.ok) {
          publish({ ...current, phase: "degraded", recoveryFailed: true });
          return false;
        }
        macListRevision += 1;
        keyNeedsVerification = false;
        const state = await port.read();
        if (state.ok && accept(state.value)) {
          void refreshMacs();
        } else {
          // The key was consumed. Do not display the previous Profile or ask for another attempt.
          publish({ ...current, phase: "degraded", profileMacs: undefined, snapshot: null });
        }
        return true;
      })().finally(() => {
        recoveryInFlight = null;
      });
      return recoveryInFlight;
    },
    revealRecoveryKey() {
      if (!recoveryClearAvailable || changingKey || keyNeedsVerification)
        return Promise.resolve(false);
      if (revealInFlight !== null) return revealInFlight;
      const revision = ++recoveryRevision;
      publish({ ...current, pairingCode: null, revealingRecoveryKey: true });
      revealInFlight = (async () => {
        if (!(await sectionSelection)) {
          publish({ ...current, revealingRecoveryKey: false });
          return false;
        }
        const outcome = await port.revealRecoveryKey();
        const recoveryKey = outcome.ok && revision === recoveryRevision ? outcome.value : null;
        publish({
          ...current,
          recoveryKey,
          revealingRecoveryKey: false,
        });
        return recoveryKey !== null;
      })().finally(() => {
        revealInFlight = null;
      });
      return revealInFlight;
    },
    selectSection(section: SettingsSection) {
      const revision = ++sectionRevision;
      selectedSection = section;
      if (section !== "profile") {
        clearRecoveryKey();
      }
      sectionSelection = (async () => {
        const outcome = await port.selectSection(section);
        return outcome.ok && revision === sectionRevision;
      })();
      if (current.snapshot === null) {
        return;
      }
      publish({ ...current, snapshot: { ...current.snapshot, section } });
      void refreshMacs();
    },
    setLaunchAtLogin(enabled: boolean) {
      if (saveInFlight !== null) return saveInFlight;
      const observedProviderRevision = providerConfirmationRevision;
      publish({ ...current, savingLaunchAtLogin: true });
      saveInFlight = (async () => {
        const outcome = await port.setLaunchAtLogin(enabled);
        if (!outcome.ok) {
          publish({
            ...current,
            phase: "degraded",
            savingLaunchAtLogin: false,
          });
          return false;
        }
        return accept(outcome.value, false, observedProviderRevision);
      })().finally(() => {
        saveInFlight = null;
      });
      return saveInFlight;
    },
    async openLoginItemsSettings() {
      const outcome = await port.openLoginItemsSettings();
      return outcome.ok;
    },
    async refreshOnFocus() {
      // Finish older reads and writes before checking the macOS setting again.
      await Promise.all([readInFlight, saveInFlight]);
      await read();
    },
    updateDisplayName(displayName: string) {
      if (displayNameSaveInFlight !== null) return displayNameSaveInFlight;
      const previousDisplayName = current.snapshot?.displayName;
      optimisticDisplayName = displayName;
      publishDisplayName(displayName);
      displayNameSaveInFlight = (async () => {
        try {
          const outcome = await port.updateDisplayName(displayName);
          optimisticDisplayName = null;
          if (outcome.ok && accept(outcome.value)) return true;
        } catch {
          optimisticDisplayName = null;
        }
        publishDisplayName(previousDisplayName);
        return false;
      })().finally(() => {
        displayNameSaveInFlight = null;
      });
      return displayNameSaveInFlight;
    },
    setProviderEnabled(provider: CodingProvider, enabled: boolean) {
      const existing = providerSavesInFlight.get(provider);
      if (existing !== undefined) return existing;

      publish({
        ...current,
        savingProviders: [...current.savingProviders, provider],
      });
      const save = (async () => {
        const outcome = await port.setProviderEnabled(provider, enabled);
        if (!outcome.ok) {
          publish({ ...current, phase: "degraded" });
          return false;
        }
        const parsed = settingsStateSchema.safeParse(outcome.value);
        const confirmedProvider = parsed.success
          ? parsed.data.providers.find((item) => item.provider === provider)
          : undefined;
        if (
          !parsed.success ||
          confirmedProvider === undefined ||
          confirmedProvider.enabled !== enabled
        ) {
          publish({ ...current, phase: "degraded" });
          return false;
        }

        if (
          current.snapshot !== null &&
          !current.snapshot.providers.some((item) => item.provider === provider)
        ) {
          publish({ ...current, phase: "degraded" });
          return false;
        }
        providerConfirmationRevision += 1;
        providerConfirmationRevisions.set(provider, providerConfirmationRevision);
        if (current.snapshot === null) {
          return accept(parsed.data);
        }
        publish({
          ...current,
          phase: "ready",
          snapshot: {
            ...current.snapshot,
            providers: current.snapshot.providers.map((item) =>
              item.provider === provider ? confirmedProvider : item,
            ),
          },
        });
        return true;
      })().finally(() => {
        providerSavesInFlight.delete(provider);
        if (current.savingProviders.includes(provider)) {
          publish({
            ...current,
            savingProviders: current.savingProviders.filter((item) => item !== provider),
          });
        }
      });
      providerSavesInFlight.set(provider, save);
      return save;
    },
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
}

export { createSettingsDelivery };
export type { SettingsDeliverySnapshot, SettingsPort, SettingsPortFaultCode, SettingsPortOutcome };
