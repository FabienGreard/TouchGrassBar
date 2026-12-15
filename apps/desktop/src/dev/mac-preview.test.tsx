// @vitest-environment happy-dom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test } from "vitest";

import { DevPreviewApp } from "./dev-preview-app";

afterEach(() => {
  cleanup();
  window.sessionStorage.clear();
});

function openPreview(url = "/?window=settings&fixture=current&syncStatus=synced#settings-profile") {
  window.history.replaceState(null, "", url);
  render(
    <QueryClientProvider client={new QueryClient()}>
      <DevPreviewApp />
    </QueryClientProvider>,
  );
}

function openAccounts() {
  fireEvent.click(screen.getByRole("button", { name: "Providers" }));
  fireEvent.click(screen.getByRole("button", { name: "Manage Codex accounts" }));
}

async function pairMac(code: string) {
  fireEvent.click(screen.getByRole("button", { name: "I have a Profile" }));
  fireEvent.change(screen.getByLabelText("Pairing code"), { target: { value: code } });
  fireEvent.change(screen.getByLabelText("TouchGrass ID"), { target: { value: "TG-7K4P9D" } });
  fireEvent.click(screen.getByRole("button", { name: "Add this Mac" }));
  await screen.findByText("Mac 3 (This Mac)");
}

test("the desktop viewer pairs a Mac and can forget it without using native credentials", async () => {
  openPreview();
  expect(screen.getByRole("complementary", { name: "Development preview" })).toBeDefined();
  const opener = screen.getByRole("button", { name: "Add a Mac" });
  fireEvent.click(opener);
  const popup = within(await screen.findByRole("dialog", { name: "Add a Mac" }));
  const first = (await popup.findByLabelText<HTMLInputElement>("Pairing code")).value;
  fireEvent.click(popup.getByRole("button", { name: "New code" }));
  const code = (await popup.findByLabelText<HTMLInputElement>("Pairing code")).value;
  expect(code).not.toBe(first);
  expect(code).toHaveLength(24);
  fireEvent.click(popup.getByRole("button", { name: "Done" }));
  await waitFor(() => expect(document.activeElement).toBe(opener));
  expect(screen.queryByLabelText("Pairing code")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Open second Mac" }));
  expect(screen.queryByText(code)).toBeNull();
  await pairMac(code);
  fireEvent.click(screen.getByRole("button", { name: "Forget Mac 1" }));
  fireEvent.click(screen.getByRole("button", { name: "Forget Mac" }));
  await waitFor(() => expect(screen.queryByRole("button", { name: "Forget Mac 1" })).toBeNull());
  expect(screen.getByText("Mac 2")).toBeDefined();
});

test("the desktop viewer warns before key-only recovery and shows the new key on the remaining Mac", async () => {
  openPreview();
  fireEvent.click(screen.getByRole("button", { name: "Enter Recovery Key…" }));
  const dialog = within(screen.getByRole("dialog"));
  fireEvent.change(dialog.getByLabelText("Recovery Key"), { target: { value: "demo-1" } });
  fireEvent.click(dialog.getByRole("button", { name: "Continue" }));
  expect(dialog.getByText(/Save the key for TG-7K4P9D/)).toBeDefined();
  fireEvent.click(dialog.getByRole("button", { name: "Recover Profile" }));
  await screen.findByText("Mac 3 (This Mac)");
  expect(screen.queryByRole("button", { name: /Forget Mac/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "View Recovery Key" }));
  expect(screen.getByLabelText<HTMLTextAreaElement>("Recovery Key").value).toBe("demo-2");
});

test("the viewer can open the second Mac from either screen without losing the code", async () => {
  openPreview("/?window=onboarding&onboardingStep=providers");
  fireEvent.click(screen.getByRole("button", { name: "Back to Settings" }));
  fireEvent.click(screen.getByRole("button", { name: "Open second Mac" }));
  expect(screen.getByRole("button", { name: "I have a Profile" })).toBeDefined();
  fireEvent.click(screen.getByRole("button", { name: "Back to Settings" }));
  fireEvent.click(screen.getByRole("button", { name: "Add a Mac" }));
  const code = (await screen.findByLabelText<HTMLInputElement>("Pairing code")).value;
  fireEvent.keyDown(document, { key: "Escape" });
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  fireEvent.click(screen.getByRole("button", { name: "Expand development preview" }));
  fireEvent.click(screen.getByRole("link", { name: "Onboarding" }));
  await pairMac(code);
});

test("the viewer keeps local provider changes on the original Mac", async () => {
  openPreview();
  openAccounts();
  fireEvent.click(await screen.findByRole("button", { name: "Disconnect Codex account 1" }));
  await screen.findByRole("button", { name: "Reconnect Codex account 1" });
  fireEvent.click(screen.getByRole("button", { name: "Profile" }));
  fireEvent.click(screen.getByRole("button", { name: "Open second Mac" }));
  fireEvent.click(screen.getByRole("button", { name: "I have a Profile" }));
  fireEvent.click(screen.getByRole("button", { name: "Use a Recovery Key" }));
  const dialog = within(screen.getByRole("dialog"));
  fireEvent.change(dialog.getByLabelText("Recovery Key"), { target: { value: "demo-1" } });
  fireEvent.click(dialog.getByRole("button", { name: "Continue" }));
  fireEvent.click(dialog.getByRole("button", { name: "Recover Profile" }));
  await screen.findByText("Mac 3 (This Mac)");
  openAccounts();
  await screen.findByRole("button", { name: "Disconnect Codex account 1" });
});

test("the viewer starts with the same weekly-only Claude quota as Settings", async () => {
  openPreview("/?window=panel&fixture=current&syncStatus=synced");
  await screen.findByText("80%");
});

test("the viewer panel shows the selected sample quota and keeps the selection on return to Settings", async () => {
  openPreview();
  openAccounts();
  fireEvent.click(await screen.findByRole("button", { name: "Show Codex account 2 in menu bar" }));
  await screen.findByRole("button", { name: "Show Codex account 1 in menu bar" });
  fireEvent.click(screen.getByRole("button", { name: "Expand development preview" }));
  fireEvent.click(screen.getByRole("link", { name: "Panel" }));
  await screen.findByText("39%");
  expect(screen.getByText("80%")).toBeTruthy();
  fireEvent.click(screen.getByRole("link", { name: "Settings" }));
  fireEvent.click(screen.getByRole("button", { name: "Manage Codex accounts" }));
  await screen.findByRole("button", { name: "Show Codex account 1 in menu bar" });
});
