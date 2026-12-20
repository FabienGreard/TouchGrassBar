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

test("the two-computer preview keeps the Profile score on both leaderboards", async () => {
  openPreview("/?fixture=current&syncStatus=synced&computers=2");
  expect(await screen.findByLabelText("17,760,000 tokens")).toBeTruthy();
  const global = within(screen.getByRole("region", { name: "Leaderboard rankings" }));
  expect(global.getByText("17.8M")).toBeTruthy();
  fireEvent.mouseDown(screen.getByRole("tab", { name: "Friends" }), { button: 0, ctrlKey: false });
  const friends = within(await screen.findByRole("region", { name: "My friends rankings" }));
  expect(friends.getByText("17.8M")).toBeTruthy();
  expect(friends.getByText("≈ $53.28")).toBeTruthy();

  for (const section of ["Usage", "Leaderboard"]) {
    fireEvent.pointerDown(screen.getByRole("button", { name: `Select ${section} period` }), {
      button: 0,
      ctrlKey: false,
      pointerType: "mouse",
    });
    fireEvent.click(await screen.findByRole("menuitemradio", { name: "7 days" }));
  }
  expect(screen.getByLabelText("95,280,000 tokens")).toBeTruthy();
  expect(friends.getByText("95.3M")).toBeTruthy();
  fireEvent.keyDown(screen.getByRole("button", { name: "Friend actions for max" }), {
    key: "Enter",
  });
  fireEvent.click(await screen.findByRole("menuitem", { name: "Remove friend" }));
  await waitFor(() => expect(friends.queryByText("max")).toBeNull());
  expect(friends.getByText("95.3M")).toBeTruthy();
});

function openAccounts() {
  fireEvent.click(screen.getByRole("button", { name: "Providers" }));
  fireEvent.click(screen.getByRole("button", { name: "Manage Codex accounts" }));
}

async function pairMac(code: string) {
  fireEvent.click(screen.getByRole("button", { name: "I have a Profile" }));
  fireEvent.change(screen.getByLabelText("Pairing code"), { target: { value: code } });
  fireEvent.change(screen.getByLabelText("TouchGrass ID"), { target: { value: "TG-7K4P9D" } });
  fireEvent.click(screen.getByRole("button", { name: "Add this computer" }));
  await screen.findByText("Mac 3 (This computer)");
}

test("the desktop viewer pairs a computer and can forget it without using native credentials", async () => {
  openPreview();
  expect(screen.getByRole("complementary", { name: "Development preview" })).toBeDefined();
  const opener = screen.getByRole("button", { name: "Add a computer" });
  fireEvent.click(opener);
  const popup = within(await screen.findByRole("dialog", { name: "Add a computer" }));
  const first = (await popup.findByLabelText<HTMLInputElement>("Pairing code")).value;
  fireEvent.click(popup.getByRole("button", { name: "New code" }));
  const code = (await popup.findByLabelText<HTMLInputElement>("Pairing code")).value;
  expect(code).not.toBe(first);
  expect(code).toHaveLength(24);
  fireEvent.click(popup.getByRole("button", { name: "Done" }));
  await waitFor(() => expect(document.activeElement).toBe(opener));
  expect(screen.queryByLabelText("Pairing code")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Open second computer" }));
  expect(screen.queryByText(code)).toBeNull();
  await pairMac(code);
  fireEvent.click(screen.getByRole("button", { name: "Forget Mac 1" }));
  fireEvent.click(screen.getByRole("button", { name: "Forget computer" }));
  await waitFor(() => expect(screen.queryByRole("button", { name: "Forget Mac 1" })).toBeNull());
  expect(screen.getByText("Linux 2")).toBeDefined();
});

test("the desktop viewer warns before key-only recovery and shows the new key on the remaining computer", async () => {
  openPreview();
  fireEvent.click(screen.getByRole("button", { name: "Enter Recovery Key…" }));
  const dialog = within(screen.getByRole("dialog"));
  fireEvent.change(dialog.getByLabelText("Recovery Key"), { target: { value: "demo-1" } });
  fireEvent.click(dialog.getByRole("button", { name: "Continue" }));
  expect(dialog.getByText(/Save the key for TG-7K4P9D/)).toBeDefined();
  fireEvent.click(dialog.getByRole("button", { name: "Recover Profile" }));
  await screen.findByText("Mac 3 (This computer)");
  expect(screen.queryByRole("button", { name: /^Forget Mac/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "View Recovery Key" }));
  expect(screen.getByLabelText<HTMLTextAreaElement>("Recovery Key").value).toBe("demo-2");
});

test("the viewer can open the second computer from either screen without losing the code", async () => {
  openPreview("/?window=onboarding&onboardingStep=providers");
  fireEvent.click(screen.getByRole("button", { name: "Back to Settings" }));
  fireEvent.click(screen.getByRole("button", { name: "Open second computer" }));
  expect(screen.getByRole("button", { name: "I have a Profile" })).toBeDefined();
  fireEvent.click(screen.getByRole("button", { name: "Back to Settings" }));
  fireEvent.click(screen.getByRole("button", { name: "Add a computer" }));
  const code = (await screen.findByLabelText<HTMLInputElement>("Pairing code")).value;
  fireEvent.keyDown(document, { key: "Escape" });
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  fireEvent.click(screen.getByRole("button", { name: "Expand development preview" }));
  fireEvent.click(screen.getByRole("link", { name: "Onboarding" }));
  await pairMac(code);
});

test("the viewer keeps local provider changes on the original computer", async () => {
  openPreview();
  openAccounts();
  fireEvent.click(await screen.findByRole("button", { name: "Disconnect Codex account 1" }));
  await screen.findByRole("button", { name: "Reconnect Codex account 1" });
  fireEvent.click(screen.getByRole("button", { name: "Profile" }));
  fireEvent.click(screen.getByRole("button", { name: "Open second computer" }));
  fireEvent.click(screen.getByRole("button", { name: "I have a Profile" }));
  fireEvent.click(screen.getByRole("button", { name: "Use a Recovery Key" }));
  const dialog = within(screen.getByRole("dialog"));
  fireEvent.change(dialog.getByLabelText("Recovery Key"), { target: { value: "demo-1" } });
  fireEvent.click(dialog.getByRole("button", { name: "Continue" }));
  fireEvent.click(dialog.getByRole("button", { name: "Recover Profile" }));
  await screen.findByText("Mac 3 (This computer)");
  openAccounts();
  await screen.findByRole("button", { name: "Disconnect Codex account 1" });
});

test("switches panel previews in place without an intermediate loading panel", () => {
  openPreview("/?fixture=current&syncStatus=synced");
  const shell = screen.getByRole("main");
  const card = screen.getByRole("region", { name: "Claude" });
  fireEvent.click(screen.getByRole("button", { name: "Expand development preview" }));
  const fixtures = within(screen.getByLabelText("Panel fixtures"));
  fireEvent.click(fixtures.getByRole("link", { name: "Unavailable" }));
  expect(window.location.search).toContain("fixture=unavailable");
  expect(screen.getByRole("region", { name: "Claude" })).toBe(card);
  expect(within(card).getByText("Quota unavailable")).toBeTruthy();
  expect(within(card).getByText("Check your Claude sign-in, then refresh.")).toBeTruthy();
  fireEvent.click(fixtures.getByRole("link", { name: "Current" }));
  expect(screen.getByRole("main")).toBe(shell);
  expect(within(card).getByText("80%")).toBeTruthy();
  expect(within(card).queryByText(/Check your Claude sign-in/)).toBeNull();
});

test("the viewer starts with the same weekly-only Claude quota as Settings", async () => {
  openPreview("/?window=panel&fixture=current&syncStatus=synced");
  await screen.findByText("80%");
});

test("names are edited in Settings and shown read-only in the panel", async () => {
  openPreview();
  openAccounts();
  fireEvent.click(await screen.findByRole("button", { name: "Rename Codex account 1" }));
  const input = screen.getByRole("textbox", { name: "Account name" });
  fireEvent.change(input, { target: { value: "  Personal  " } });
  fireEvent.keyDown(input, { key: "Enter" });
  const savedName = await waitFor(() => {
    const button = screen.getByRole("button", { name: "Rename Personal" });
    expect(button.hasAttribute("disabled")).toBe(false);
    return button;
  });
  fireEvent.click(savedName);
  const draft = screen.getByRole("textbox", { name: "Account name" });
  fireEvent.change(draft, { target: { value: "Discard this" } });
  fireEvent.keyDown(draft, { key: "Escape" });
  expect(screen.getByRole("button", { name: "Rename Personal" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Expand development preview" }));
  fireEvent.click(screen.getByRole("link", { name: "Panel" }));
  await screen.findByText("Personal");
  expect(screen.queryByRole("button", { name: /Rename/ })).toBeNull();
  expect(screen.queryByRole("textbox")).toBeNull();
  expect(screen.queryByRole("button", { name: /^(Previous|Next) Codex account/ })).toBeNull();
});

test("one horizontal trackpad gesture advances once and vertical scrolling leaves the selection alone", async () => {
  openPreview("/?window=panel&fixture=current&syncStatus=synced");
  const card = await screen.findByRole("region", { name: "Claude" });
  fireEvent.wheel(card, { deltaX: 70, deltaY: 110 });
  expect(screen.getByText("80%")).toBeTruthy();
  fireEvent.wheel(card, { deltaX: 70, deltaY: 1 });
  await screen.findByText("65%");
  fireEvent.wheel(card, { deltaX: 74 });
  await waitFor(() => expect(screen.getByText("65%")).toBeTruthy());
  expect(screen.getByText("74%")).toBeTruthy();
});

test("the carousel follows arrow keys and keeps focus on the chosen account", async () => {
  openPreview("/?window=panel&fixture=current&syncStatus=synced");
  const first = await screen.findByRole("button", { name: "Show Codex account 1 of 2" });
  first.focus();
  fireEvent.keyDown(first, { key: "ArrowRight" });
  await screen.findByText("39%");
  expect(
    document.activeElement === screen.getByRole("button", { name: "Show Codex account 2 of 2" }),
  ).toBe(true);
});

test("the carousel skips a disconnected account and hides dots for a single account", async () => {
  openPreview();
  openAccounts();
  fireEvent.click(await screen.findByRole("button", { name: "Disconnect Codex account 1" }));
  await screen.findByRole("button", { name: "Reconnect Codex account 1" });
  fireEvent.click(screen.getByRole("button", { name: "Expand development preview" }));
  fireEvent.click(screen.getByRole("link", { name: "Panel" }));
  await screen.findByText("39%");
  expect(screen.queryByRole("group", { name: "Codex accounts" })).toBeNull();
  expect(screen.getByRole("group", { name: "Claude accounts" })).toBeTruthy();
  expect(screen.getByText("Account 2")).toBeTruthy();
});

test("the dots select a subscription independently for each provider", async () => {
  openPreview("/?window=panel&fixture=current&syncStatus=synced");
  const next = await screen.findByRole("button", { name: "Show Claude account 2 of 2" });
  fireEvent.click(next);
  await screen.findByText("65%");
  expect(screen.getByText("74%")).toBeTruthy();
  expect(screen.getByText("27%")).toBeTruthy();
  expect(screen.queryByText("80%")).toBeNull();
  expect(next.getAttribute("aria-current")).toBe("true");
  fireEvent.click(screen.getByRole("button", { name: "Show Claude account 1 of 2" }));
  await screen.findByText("80%");
  expect(screen.queryByText("27%")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Show Codex account 2 of 2" }));
  await screen.findByText("39%");
  expect(screen.getByText("80%")).toBeTruthy();
});

test("the panel keeps the selected quota through a visit to Settings", async () => {
  openPreview("/?window=panel&fixture=current&syncStatus=synced");
  fireEvent.click(await screen.findByRole("button", { name: "Show Codex account 2 of 2" }));
  await screen.findByText("39%");
  fireEvent.click(screen.getByRole("button", { name: "Expand development preview" }));
  fireEvent.click(screen.getByRole("link", { name: "Settings" }));
  openAccounts();
  await screen.findByRole("button", { name: "Rename Codex account 2" });
  expect(screen.queryByText("Menu bar")).toBeNull();
  fireEvent.click(screen.getByRole("link", { name: "Panel" }));
  await screen.findByText("39%");
  expect(screen.getByText("80%")).toBeTruthy();
  expect(
    screen.getByRole("button", { name: "Show Codex account 2 of 2" }).getAttribute("aria-current"),
  ).toBe("true");
});
