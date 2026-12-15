// @vitest-environment happy-dom

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { Window as HappyWindow } from "happy-dom";
import { afterEach, expect, test, vi } from "vitest";

import { ProfileSettings } from "./profile-settings";

declare const window: HappyWindow;

afterEach(cleanup);

function settings() {
  const access = {
    macs: [
      { generation: 1, activatedAt: 12345, current: false, hasCurrentKey: false },
      { generation: 2, activatedAt: 23456, current: true, hasCurrentKey: false },
      { generation: 3, activatedAt: 34567, current: false, hasCurrentKey: false },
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

test("a Mac can only forget another Mac after confirmation", async () => {
  const access = settings();
  expect(screen.getByText("Connected Macs")).toBeDefined();
  expect(screen.getByText("Mac 2 (This Mac)")).toBeDefined();
  expect(screen.getAllByRole("button", { name: /Forget Mac/ })).toHaveLength(2);
  const opener = screen.getByRole("button", { name: "Forget Mac 3" });
  fireEvent.click(opener);
  const dialog = screen.getByRole("dialog", { name: "Forget Mac 3?" });
  expect(dialog.textContent).toContain("pending uploads");
  expect(dialog.textContent).toContain("Other Macs stay connected");
  expect(dialog.textContent).toContain("new Recovery Key");
  expect(access.forgetMac).not.toHaveBeenCalled();
  fireEvent.keyDown(document, { key: "Escape" });
  expect(access.forgetMac).not.toHaveBeenCalled();
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  await window.happyDOM.waitUntilComplete();
  expect(document.activeElement).toBe(opener);
  fireEvent.click(screen.getByRole("button", { name: "Forget Mac 1" }));
  fireEvent.click(screen.getByRole("button", { name: "Forget Mac" }));
  expect(access.forgetMac).toHaveBeenCalledExactlyOnceWith(1);
  await waitFor(() =>
    expect(screen.getByRole("status").textContent).toContain("Save the new Recovery Key"),
  );
});

test("a trusted Mac can replace a missing or outdated key without ending sessions", async () => {
  const access = settings();
  expect(screen.queryByRole("button", { name: "View Recovery Key" })).toBeNull();
  expect(screen.getByText(/key on this Mac is missing or out of date/i)).toBeDefined();
  fireEvent.click(screen.getByRole("button", { name: "Replace key…" }));
  expect(screen.getByRole("dialog").textContent).toContain("All Macs stay connected");
  expect(access.replaceRecoveryKey).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Replace key" }));
  await waitFor(() => expect(access.replaceRecoveryKey).toHaveBeenCalledOnce());
});
