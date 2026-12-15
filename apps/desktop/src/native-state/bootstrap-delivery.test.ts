import { describe, expect, test, vi } from "vitest";

import { createBootstrapDelivery, type BootstrapPort } from "@/native-state/bootstrap-delivery";

const bootstrapState = {
  bootstrap: "required",
  contractVersion: 4,
  currentVersion: "1.2.3",
  displayName: null,
  persistence: "available",
  profileProvisioning: "not-authorized",
  providers: [
    { displayName: "Codex", provider: "codex", status: "detected" },
    { displayName: "Claude", provider: "claude", status: "not-detected" },
  ],
} as const;

const recoveryCredentials = {
  recoveryKey: "2".repeat(48),
  touchGrassId: "TG-234567",
};

function port(): BootstrapPort {
  return {
    complete: vi.fn(async () => ({
      ok: true as const,
      value: {
        ...bootstrapState,
        bootstrap: "completed",
        displayName: "Fabien",
        profileProvisioning: "profile-pending",
      },
    })),
    connectMac: vi.fn(async () => ({ ok: true as const, value: undefined })),
    hide: vi.fn(async () => ({ ok: true as const, value: undefined })),
    read: vi.fn(async () => ({ ok: true as const, value: bootstrapState })),
    recoverProfile: vi.fn(async () => ({
      ok: true as const,
      value: undefined,
    })),
  };
}

describe("bootstrap delivery", () => {
  test("invalid proof leaves the original setup available after cancel", async () => {
    const native = port();
    const delivery = createBootstrapDelivery(native);
    await delivery.read();
    const previous = delivery.getSnapshot();
    native.recoverProfile = vi
      .fn()
      .mockResolvedValue({ ok: false, fault: { code: "profile-recovery-unavailable" } });
    expect(await delivery.recoverProfile(recoveryCredentials)).toBe(false);
    expect(delivery.getSnapshot()).toEqual(previous);
    expect(native.hide).not.toHaveBeenCalled();
  });

  test("a failed refresh after native recovery never asks for the used key again", async () => {
    const native = port();
    native.read = vi
      .fn()
      .mockResolvedValue({ ok: false, fault: { code: "bootstrap-state-unavailable" } });
    const delivery = createBootstrapDelivery(native);
    expect(await delivery.recoverProfile(recoveryCredentials)).toBe(true);
    expect(delivery.getSnapshot()).toMatchObject({ phase: "degraded", submitting: false });
    expect(native.hide).toHaveBeenCalledOnce();
  });

  test("keeps onboarding visible while Profile creation is Pending", async () => {
    const native = port();
    const delivery = createBootstrapDelivery(native);

    await delivery.read();
    expect(delivery.getSnapshot()).toEqual({
      phase: "ready",
      snapshot: bootstrapState,
      submitting: false,
    });

    expect(await delivery.complete("  Fabien  ")).toBe(false);
    expect(native.complete).toHaveBeenCalledWith("Fabien");
    expect(native.hide).not.toHaveBeenCalled();
    expect(delivery.getSnapshot()).toMatchObject({
      phase: "ready",
      snapshot: {
        bootstrap: "completed",
        profileProvisioning: "profile-pending",
      },
      submitting: false,
    });
  });

  test("closes onboarding after Profile creation is Ready", async () => {
    const native = port();
    native.complete = vi.fn(async () => ({
      ok: true as const,
      value: {
        ...bootstrapState,
        bootstrap: "completed",
        displayName: "Fabien",
        profileProvisioning: "ready",
      },
    }));
    const delivery = createBootstrapDelivery(native);
    await delivery.read();

    expect(await delivery.complete("Fabien")).toBe(true);
    expect(native.hide).toHaveBeenCalledOnce();
  });

  test("coalesces duplicate completion and closes invalid or raw native shapes", async () => {
    let finish!: (value: unknown) => void;
    const completion = new Promise<unknown>((resolve) => {
      finish = resolve;
    });
    const native = port();
    native.complete = vi.fn(async () => ({
      ok: true as const,
      value: await completion,
    }));
    const delivery = createBootstrapDelivery(native);
    await delivery.read();

    const first = delivery.complete("Fabien");
    const joined = delivery.complete("Fabien");
    expect(joined).toBe(first);
    finish({ ...bootstrapState, localPath: "/private/provider" });

    expect(await first).toBe(false);
    expect(native.complete).toHaveBeenCalledOnce();
    expect(delivery.getSnapshot().phase).toBe("degraded");
  });

  test("fails closed when the completed onboarding surface cannot close", async () => {
    const native = port();
    native.complete = vi.fn(async () => ({
      ok: true as const,
      value: {
        ...bootstrapState,
        bootstrap: "completed",
        displayName: "Fabien",
        profileProvisioning: "ready",
      },
    }));
    native.hide = vi.fn(async () => ({
      fault: { code: "surface-unavailable" as const },
      ok: false as const,
    }));
    const delivery = createBootstrapDelivery(native);
    await delivery.read();

    expect(await delivery.complete("Fabien")).toBe(false);
    expect(native.hide).toHaveBeenCalledOnce();
  });

  test("pairing closes onboarding without invoking recovery or retaining the code", async () => {
    const native = port();
    native.read = vi.fn(async () => ({
      ok: true as const,
      value: {
        ...bootstrapState,
        bootstrap: "completed" as const,
        displayName: "Connected",
        profileProvisioning: "ready" as const,
        touchGrassId: "TG-234567",
      },
    }));
    const delivery = createBootstrapDelivery(native);
    const credentials = { pairingCode: "X".repeat(24), touchGrassId: "TG-234567" };
    expect(await delivery.connectMac(credentials)).toBe(true);
    expect(native.connectMac).toHaveBeenCalledWith(credentials);
    expect(native.recoverProfile).not.toHaveBeenCalled();
    expect(native.hide).toHaveBeenCalledOnce();
    expect(JSON.stringify(delivery.getSnapshot())).not.toContain(credentials.pairingCode);
  });

  test("recovers through native custody and closes only after Ready", async () => {
    const native = port();
    native.read = vi.fn(async () => ({
      ok: true as const,
      value: {
        ...bootstrapState,
        bootstrap: "completed" as const,
        displayName: "Recovered",
        profileProvisioning: "ready" as const,
        touchGrassId: "TG-234567",
      },
    }));
    const delivery = createBootstrapDelivery(native);

    expect(await delivery.recoverProfile(recoveryCredentials)).toBe(true);
    expect(native.recoverProfile).toHaveBeenCalledWith(recoveryCredentials);
    expect(native.hide).toHaveBeenCalledOnce();
  });
});

test("failed pairing leaves the original setup options available", async () => {
  const native = port();
  native.connectMac = vi.fn(async () => ({
    ok: false as const,
    fault: { code: "mac-connection-unavailable" as const },
  }));
  const delivery = createBootstrapDelivery(native);
  await delivery.read();
  expect(
    await delivery.connectMac({ pairingCode: "X".repeat(24), touchGrassId: "TG-234567" }),
  ).toBe(false);
  expect(delivery.getSnapshot()).toEqual({
    phase: "ready",
    snapshot: bootstrapState,
    submitting: false,
  });
  expect(native.complete).not.toHaveBeenCalled();
  expect(native.recoverProfile).not.toHaveBeenCalled();
  expect(native.hide).not.toHaveBeenCalled();
});
