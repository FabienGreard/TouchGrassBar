import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  SETTINGS_NAVIGATION_EVENT,
  SETTINGS_RECOVERY_CLEAR_EVENT,
  trustedMacSchema,
  macResultSchema,
} from "@touchgrass/contracts";

import type {
  SettingsPort,
  SettingsPortFaultCode,
  SettingsPortOutcome,
} from "@/native-state/settings-delivery";

type TauriSettingsBindings = {
  invoke: (command: string, payload?: Record<string, unknown>) => Promise<unknown>;
  listen: (event: string, receive: (event: { payload: unknown }) => void) => Promise<() => void>;
};

const defaultBindings: TauriSettingsBindings = {
  invoke: (command, payload) => invoke<unknown>(command, payload),
  listen: (event, receive) => listen<unknown>(event, receive),
};

const recoveryKeyPattern = /^[23456789ABCDEFGHJKMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz]{48}$/;

const trustedMacsSchema = trustedMacSchema.array();

async function closedInvoke(
  bindings: TauriSettingsBindings,
  command: string,
  fault: SettingsPortFaultCode,
  payload?: Record<string, unknown>,
): Promise<SettingsPortOutcome<unknown>> {
  try {
    return { ok: true, value: await bindings.invoke(command, payload) };
  } catch {
    return { fault: { code: fault }, ok: false };
  }
}

function createTauriSettingsAdapter(
  bindings: TauriSettingsBindings = defaultBindings,
): SettingsPort {
  return {
    listProfileMacs: async () => {
      const outcome = await closedInvoke(bindings, "list_profile_macs", "profile-macs-unavailable");
      if (!outcome.ok) return outcome;
      const parsed = trustedMacsSchema.safeParse(outcome.value);
      if (
        !parsed.success ||
        parsed.data.some((mac) => mac.generation < 1 || (mac.hasCurrentKey && !mac.current)) ||
        parsed.data.filter((mac) => mac.current).length !== 1 ||
        new Set(parsed.data.map((mac) => mac.generation)).size !== parsed.data.length
      ) {
        return { fault: { code: "profile-macs-unavailable" }, ok: false };
      }
      return { ok: true, value: parsed.data };
    },
    replaceRecoveryKey: () =>
      closedInvoke(bindings, "replace_recovery_key", "recovery-key-unavailable"),
    revokeProfileMac: (generation) =>
      closedInvoke(bindings, "revoke_profile_mac", "profile-macs-unavailable", { generation }),
    createPairingCode: async () => {
      const outcome = await closedInvoke(bindings, "manage_macs", "mac-settings-unavailable", {
        operation: { kind: "pair" },
      });
      if (!outcome.ok) return outcome;
      const result = macResultSchema.safeParse(outcome.value);
      if (!result.success || result.data.kind !== "pair") {
        return { fault: { code: "mac-settings-unavailable" }, ok: false };
      }
      return { ok: true, value: result.data.pairingCode };
    },
    openLoginItemsSettings: async () => {
      const outcome = await closedInvoke(
        bindings,
        "open_login_items_settings",
        "login-items-settings-unavailable",
      );
      return outcome.ok ? { ok: true, value: undefined } : outcome;
    },
    hide: async () => {
      const outcome = await closedInvoke(bindings, "hide_surface", "surface-unavailable");
      return outcome.ok ? { ok: true, value: undefined } : outcome;
    },
    read: () => closedInvoke(bindings, "get_settings_state", "settings-state-unavailable"),
    recoverProfile: async (credentials) => {
      const outcome = await closedInvoke(
        bindings,
        "recover_profile",
        "profile-recovery-unavailable",
        {
          recoveryKey: credentials.recoveryKey,
          touchGrassId: credentials.touchGrassId,
        },
      );
      return outcome.ok ? { ok: true, value: undefined } : outcome;
    },
    revealRecoveryKey: async () => {
      const outcome = await closedInvoke(
        bindings,
        "reveal_recovery_key",
        "recovery-key-unavailable",
      );
      if (
        !outcome.ok ||
        typeof outcome.value !== "string" ||
        !recoveryKeyPattern.test(outcome.value)
      ) {
        return {
          fault: { code: "recovery-key-unavailable" },
          ok: false,
        };
      }
      return { ok: true, value: outcome.value };
    },
    selectSection: async (section) => {
      const outcome = await closedInvoke(
        bindings,
        "select_settings_section",
        "settings-section-unavailable",
        { section },
      );
      return outcome.ok ? { ok: true, value: undefined } : outcome;
    },
    setLaunchAtLogin: (enabled) =>
      closedInvoke(bindings, "set_launch_at_login", "launch-at-login-unavailable", { enabled }),
    updateDisplayName: (displayName) =>
      closedInvoke(bindings, "update_profile_display_name", "display-name-update-unavailable", {
        displayName,
      }),
    setProviderEnabled: (provider, enabled) =>
      closedInvoke(bindings, "set_provider_enabled", "provider-setting-unavailable", {
        enabled,
        provider,
      }),
    subscribeNavigation: async (receive) => {
      try {
        const stop = await bindings.listen(SETTINGS_NAVIGATION_EVENT, ({ payload }) =>
          receive(payload),
        );
        return { ok: true, value: stop };
      } catch {
        return {
          fault: { code: "navigation-stream-unavailable" },
          ok: false,
        };
      }
    },
    subscribeRecoveryClear: async (receive) => {
      try {
        const stop = await bindings.listen(SETTINGS_RECOVERY_CLEAR_EVENT, () => receive());
        return { ok: true, value: stop };
      } catch {
        return {
          fault: { code: "recovery-clear-stream-unavailable" },
          ok: false,
        };
      }
    },
  };
}

export { createTauriSettingsAdapter };
export type { TauriSettingsBindings };
