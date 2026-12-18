// @vitest-environment happy-dom

import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { Window as HappyWindow } from "happy-dom";
import { afterEach, expect, test, vi } from "vitest";

import { ProfileSettings } from "./profile-settings";

declare const window: HappyWindow;

afterEach(cleanup);

function settings(pairingCode: string | null = null) {
  const access = {
    pairingCode,
    createPairingCode: vi.fn().mockResolvedValue(true),
    hideCode: vi.fn(),
    macs: [
      {
        generation: 1,
        platform: "macos" as const,
        activatedAt: 12345,
        lastSyncedAt: null,
        incomplete: true,
        current: false,
        hasCurrentKey: false,
      },
      {
        generation: 2,
        platform: "linux" as const,
        activatedAt: 23456,
        lastSyncedAt: 78901,
        incomplete: false,
        current: true,
        hasCurrentKey: false,
      },
      {
        generation: 3,
        platform: "unknown" as const,
        activatedAt: 34567,
        lastSyncedAt: 78901,
        incomplete: false,
        current: false,
        hasCurrentKey: false,
      },
    ],
    forgetMac: vi.fn().mockResolvedValue(true),
    refreshMacs: vi.fn(),
    replaceRecoveryKey: vi.fn().mockResolvedValue(true),
  };
  render(
    <ProfileSettings
      profile={{
        displayName: "Tester",
        recoveryKeySuffix: "K9m",
        touchGrassId: "TG-234567",
        access,
      }}
      profileProvisioning="ready"
    />,
  );
  return access;
}

test("Connected computers shows upload coverage and creates a separate pairing code", async () => {
  const access = settings();
  expect(screen.getAllByRole("heading", { name: "Connected computers" })).toHaveLength(1);
  const macs = within(screen.getByRole("region", { name: "Connected computers" }));
  const recovery = within(screen.getByRole("region", { name: "Recovery" }));
  expect(macs.getByRole("button", { name: "Forget Mac 1" })).toBeDefined();
  expect(recovery.getByRole("button", { name: "Replace key…" })).toBeDefined();
  expect(recovery.getByRole("button", { name: "Enter Recovery Key…" })).toBeDefined();
  expect(screen.getByText("Incomplete · No usage uploaded")).toBeDefined();
  expect(screen.getAllByText(/Last upload/)).toHaveLength(2);
  fireEvent.click(screen.getByRole("button", { name: "Add a computer" }));
  await waitFor(() => expect(access.createPairingCode).toHaveBeenCalledOnce());
  expect(access.replaceRecoveryKey).not.toHaveBeenCalled();
  expect(access.forgetMac).not.toHaveBeenCalled();
});

test("the pairing popup shows both values and can issue a new code", async () => {
  const access = settings("X".repeat(24));
  const popup = within(screen.getByRole("dialog", { name: "Add a computer" }));
  expect(popup.getByText(/within five minutes/)).toBeDefined();
  expect(popup.getByText("TG-234567")).toBeDefined();
  expect(popup.getByLabelText<HTMLInputElement>("Pairing code").value).toBe("X".repeat(24));
  fireEvent.click(popup.getByRole("button", { name: "New code" }));
  await waitFor(() => expect(access.createPairingCode).toHaveBeenCalledOnce());
  fireEvent.keyDown(document, { key: "Escape" });
  expect(access.hideCode).toHaveBeenCalledOnce();
});

test("a computer can only forget another computer after confirmation", async () => {
  const access = settings();
  expect(screen.getByText("Connected computers")).toBeDefined();
  expect(screen.getByText("Linux 2 (This computer)")).toBeDefined();
  expect(screen.getAllByRole("button", { name: /^Forget (Mac|Linux|Computer) / })).toHaveLength(2);
  const opener = screen.getByRole("button", { name: "Forget Computer 3" });
  fireEvent.click(opener);
  const dialog = screen.getByRole("dialog", { name: "Forget Computer 3?" });
  expect(dialog.textContent).toContain("pending uploads");
  expect(dialog.textContent).toContain("Other computers stay connected");
  expect(dialog.textContent).toContain("new Recovery Key");
  expect(access.forgetMac).not.toHaveBeenCalled();
  fireEvent.keyDown(document, { key: "Escape" });
  expect(access.forgetMac).not.toHaveBeenCalled();
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  await window.happyDOM.waitUntilComplete();
  expect(document.activeElement).toBe(opener);
  fireEvent.click(screen.getByRole("button", { name: "Forget Mac 1" }));
  fireEvent.click(screen.getByRole("button", { name: "Forget computer" }));
  expect(access.forgetMac).toHaveBeenCalledExactlyOnceWith(1);
  await waitFor(() =>
    expect(screen.getByRole("status").textContent).toContain("Save the new Recovery Key"),
  );
});

test("a trusted computer can replace a missing or outdated key without ending sessions", async () => {
  const access = settings();
  expect(screen.queryByRole("button", { name: "View Recovery Key" })).toBeNull();
  expect(screen.getByText(/key on this computer is missing or out of date/i)).toBeDefined();
  fireEvent.click(screen.getByRole("button", { name: "Replace key…" }));
  expect(screen.getByRole("dialog").textContent).toContain("All computers stay connected");
  expect(access.replaceRecoveryKey).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Replace key" }));
  await waitFor(() => expect(access.replaceRecoveryKey).toHaveBeenCalledOnce());
});
