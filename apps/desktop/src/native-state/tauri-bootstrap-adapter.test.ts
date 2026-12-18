import { describe, expect, test, vi } from "vitest";

import { createBootstrapDelivery } from "@/native-state/bootstrap-delivery";
import {
  createTauriBootstrapAdapter,
  type TauriBootstrapBindings,
} from "@/native-state/tauri-bootstrap-adapter";

describe("Tauri bootstrap adapter", () => {
  const recoveryCredentials = {
    recoveryKey: "2".repeat(48),
    touchGrassId: "TG-234567",
  };

  test("accepts only a confirmed Mac connection", async () => {
    const invoke = vi
      .fn()
      .mockResolvedValueOnce({ kind: "unavailable" })
      .mockResolvedValueOnce({ kind: "connected", detail: "private" })
      .mockResolvedValueOnce({ kind: "connected" });
    const adapter = createTauriBootstrapAdapter({ invoke });
    const credentials = { pairingCode: "A".repeat(24), touchGrassId: "TG-234567" };
    const unavailable = { ok: false, fault: { code: "mac-connection-unavailable" } };
    expect(await adapter.connectMac(credentials)).toEqual(unavailable);
    expect(await adapter.connectMac(credentials)).toEqual(unavailable);
    expect(await adapter.connectMac(credentials)).toEqual({ ok: true, value: undefined });
    expect(invoke).toHaveBeenCalledWith("connect_mac", credentials);
  });

  test("uses the closed bootstrap commands and exact completion payload", async () => {
    const bindings: TauriBootstrapBindings = {
      invoke: vi.fn(async (command) => ({ command })),
    };
    const adapter = createTauriBootstrapAdapter(bindings);

    await adapter.read();
    await adapter.complete("Fabien");
    await adapter.recoverProfile(recoveryCredentials);
    await adapter.hide();

    expect(bindings.invoke).toHaveBeenNthCalledWith(1, "get_bootstrap_state", undefined);
    expect(bindings.invoke).toHaveBeenNthCalledWith(2, "complete_bootstrap", {
      displayName: "Fabien",
    });
    expect(bindings.invoke).toHaveBeenNthCalledWith(3, "recover_profile", recoveryCredentials);
    expect(bindings.invoke).toHaveBeenNthCalledWith(4, "hide_surface", undefined);
  });

  test("contains raw native failures behind bounded fault codes", async () => {
    const adapter = createTauriBootstrapAdapter({
      invoke: vi.fn(() => Promise.reject(new Error("private path detail"))),
    });

    expect(await adapter.read()).toEqual({
      fault: { code: "bootstrap-state-unavailable" },
      ok: false,
    });
    expect(await adapter.complete("Fabien")).toEqual({
      fault: { code: "bootstrap-completion-unavailable" },
      ok: false,
    });
    expect(await adapter.recoverProfile(recoveryCredentials)).toEqual({
      fault: { code: "profile-recovery-unavailable" },
      ok: false,
    });
    expect(await adapter.hide()).toEqual({
      fault: { code: "surface-unavailable" },
      ok: false,
    });
  });
});

test("only a valid wallet failure reaches pairing as an unlock instruction", async () => {
  const invoke = vi
    .fn()
    .mockResolvedValueOnce({ kind: "walletUnavailable" })
    .mockResolvedValueOnce({ kind: "walletUnavailable", detail: "private" });
  const delivery = createBootstrapDelivery(createTauriBootstrapAdapter({ invoke }));
  const credentials = { pairingCode: "X".repeat(24), touchGrassId: "TG-234567" };
  expect(await delivery.connectMac(credentials)).toBe("wallet-unavailable");
  expect(await delivery.connectMac(credentials)).toBe(false);
  expect(invoke).toHaveBeenCalledTimes(2);
});
