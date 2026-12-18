// @vitest-environment happy-dom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { invoke } from "@tauri-apps/api/core";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";

import { createPreviewAccounts } from "@/dev/preview-accounts";
import { usePreviewAccounts } from "@/dev/preview-folder";

import type { ProviderAccountsAdapter } from "./provider-accounts";
import { SettingsScreen } from "./settings-screen";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.resetAllMocks();
});

function PreviewSettings() {
  const { accountAdapter, folderDialog } = usePreviewAccounts();
  return (
    <>
      <SettingsScreen
        accountAdapter={accountAdapter}
        providers={[
          { provider: "codex", displayName: "Codex", enabled: true, state: "detected" },
          { provider: "claude", displayName: "Claude", enabled: true, state: "detected" },
        ]}
        section="providers"
      />
      {folderDialog}
    </>
  );
}

async function clickAccountButton(name: string) {
  const button = await screen.findByRole("button", { name });
  await waitFor(() => expect(button.hasAttribute("disabled")).toBe(false));
  fireEvent.click(button);
}

test("each provider groups its switch and accounts under its own heading", async () => {
  render(
    <QueryClientProvider client={new QueryClient()}>
      <PreviewSettings />
    </QueryClientProvider>,
  );
  const codex = within(screen.getByRole("article", { name: "Codex" }));
  const claude = within(screen.getByRole("article", { name: "Claude" }));
  expect(codex.getByRole("heading", { name: "Codex", level: 2 })).toBeTruthy();
  expect(codex.getByRole("switch", { name: /Show Codex/ })).toBeTruthy();
  const manage = codex.getByRole("button", { name: "Manage Codex accounts" });
  fireEvent.click(manage);
  expect(manage.getAttribute("aria-expanded")).toBe("true");
  await codex.findByRole("button", { name: "Rename Codex account 1" });
  expect(claude.queryByRole("button", { name: /Rename/ })).toBeNull();
  fireEvent.click(manage);
  expect(manage.getAttribute("aria-expanded")).toBe("false");
  expect(codex.queryByRole("button", { name: /Rename/ })).toBeNull();
});

test.each(["Claude", "Codex"])(
  "guides a separate %s sign-in and keeps switching in the panel",
  async (name) => {
    render(
      <QueryClientProvider client={new QueryClient()}>
        <PreviewSettings />
      </QueryClientProvider>,
    );
    const tool = name === "Claude" ? "Claude Code" : "Codex";
    await clickAccountButton(`Manage ${name} accounts`);
    await clickAccountButton(`Add ${name} account…`);
    await screen.findByRole("dialog", { name: `Add ${name} account` });
    const input = await screen.findByRole("textbox", { name: "Account name" });
    fireEvent.change(input, { target: { value: "  Team  " } });
    await clickAccountButton(`Continue in ${tool}`);
    await clickAccountButton("Simulate sign-in");
    await screen.findByText("Team");
    await clickAccountButton("Copy launch command for Team");
    await screen.findByText("Preview only. The clipboard did not change.");
    expect(screen.queryAllByRole("button", { name: /show .* in menu bar/i })).toHaveLength(0);
    fireEvent.click(screen.getByText("Team"));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("textbox", { name: "Account name" })).toHaveProperty("value", "Team");
    fireEvent.change(await screen.findByRole("textbox", { name: "Account name" }), {
      target: { value: "Studio" },
    });
    const editor = screen.getByRole("textbox", { name: "Account name" });
    expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Cancel rename" })).toBeNull();
    fireEvent.blur(editor);
    await screen.findByText("Studio");
    await clickAccountButton("Disconnect Studio");
    await screen.findByText("Disconnected");
    expect(screen.getByRole("button", { name: "Reconnect Studio" })).toBeTruthy();
    expect(invoke).not.toHaveBeenCalled();
  },
);

test("the weekly quota stays usable when Claude reports no five-hour limit", async () => {
  render(
    <QueryClientProvider client={new QueryClient()}>
      <PreviewSettings />
    </QueryClientProvider>,
  );
  await clickAccountButton("Manage Claude accounts");
  const first = within(await screen.findByRole("group", { name: "Claude account 1" }));
  expect(first.getByText("5-hour limit")).toBeTruthy();
  expect(first.getByText("Unavailable")).toBeTruthy();
  expect(first.getByText("Weekly limit")).toBeTruthy();
  expect(first.getByText("80% left")).toBeTruthy();
  expect(first.getByText(/^Reset /)).toBeTruthy();
  expect(screen.queryByRole("progressbar")).toBeNull();
  expect(screen.queryByText("Some account data is unavailable.")).toBeNull();
});

test("cancelling native sign-in closes only that request and a retry can report a missing CLI", async () => {
  let finish: ((result: string) => void) | undefined;
  let signIns = 0;
  vi.mocked(invoke).mockImplementation(async (command) => {
    if (command === "get_provider_accounts")
      return { status: "available", accounts: [], hasMore: false };
    if (command === "sign_in_provider_account") {
      if (signIns++ > 0) return "missingCli";
      return new Promise<string>((resolve) => {
        finish = resolve;
      });
    }
    if (command === "cancel_provider_sign_in") finish?.("cancelled");
    return null;
  });
  openCodexAccounts();
  async function start() {
    await clickAccountButton("Add Codex account…");
    const input = await screen.findByRole("textbox", { name: "Account name" });
    fireEvent.change(input, { target: { value: "  " } });
    expect(screen.getByRole("button", { name: "Continue in Codex" }).hasAttribute("disabled")).toBe(
      true,
    );
    fireEvent.change(input, { target: { value: " Work " } });
    await clickAccountButton("Continue in Codex");
  }
  await start();
  await screen.findByText("Waiting for Codex");
  const setup = vi
    .mocked(invoke)
    .mock.calls.find(([cmd]) => cmd === "sign_in_provider_account")?.[1];
  expect(setup).toEqual({ provider: "codex", name: "Work", requestId: expect.any(String) });
  await clickAccountButton("Cancel sign-in");
  expect(invoke).toHaveBeenCalledWith("cancel_provider_sign_in", {
    requestId: (setup as { requestId: string }).requestId,
  });
  await start();
  await screen.findByText("Install Codex on this computer, then try again.");
  expect(screen.queryByText("Work")).toBeNull();
});

test("the browser preview changes sample accounts without calling native commands", async () => {
  render(
    <QueryClientProvider client={new QueryClient()}>
      <PreviewSettings />
    </QueryClientProvider>,
  );
  for (const name of ["Codex", "Claude"]) {
    await clickAccountButton(`Manage ${name} accounts`);
    await screen.findByText(`${name} account 2`);
    await clickAccountButton(`Add ${name} account…`);
    await screen.findByRole("dialog", { name: `Add ${name} account` });
    await clickAccountButton("Cancel");
    await clickAccountButton(`Add ${name} account…`);
    await clickAccountButton("Connect an existing profile");
    fireEvent.change(await screen.findByRole("textbox", { name: "Account name" }), {
      target: { value: "Office" },
    });
    await clickAccountButton("Choose folder…");
    await clickAccountButton("Use sample folder");
    await clickAccountButton("Disconnect Office");
    await clickAccountButton("Reconnect Office");
    await screen.findByRole("button", { name: "Disconnect Office" });
    await clickAccountButton(`Manage ${name} accounts`);
  }
  expect(invoke).not.toHaveBeenCalled();
});

test.each(["codex", "claude"] as const)(
  "keeps each %s account visible through cancellation, disconnect, and reconnect",
  async (provider) => {
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    const displayName = provider === "codex" ? "Codex" : "Claude";
    const accounts = [1, 2].map((slot) => ({
      slot,
      managed: false,
      selected: slot === 1,
      connected: true,
      reading: slot === 1 ? "failed" : "partial",
      quota: {
        provider,
        availability: "current",
        observedAt: "2026-12-10T00:00:00Z",
        quotaLanes: [
          {
            label: "Weekly limit",
            unit: "percent",
            allowance: 100,
            remaining: slot === 1 ? 80 : 30,
            resetAt: null,
          },
        ],
      },
    }));
    vi.mocked(invoke).mockImplementation(async (command, payload) => {
      if (command === "set_provider_account_connected") {
        const { slot, connected } = payload as { slot: number; connected: boolean };
        accounts[slot - 1]!.connected = connected;
      }
      if (command === "get_provider_accounts") {
        return { status: "available", accounts: structuredClone(accounts), hasMore: false };
      }
      return command === "add_provider_account" ? "cancelled" : "saved";
    });
    render(
      <QueryClientProvider client={new QueryClient()}>
        <SettingsScreen
          providers={[{ provider, displayName, enabled: true, state: "detected" }]}
          section="providers"
        />
      </QueryClientProvider>,
    );
    fireEvent.click(screen.getByRole("button", { name: `Manage ${displayName} accounts` }));
    await screen.findByText(/Could not read the account\./);
    expect(screen.queryByText("Some account data is unavailable.")).toBeNull();
    if (provider === "claude") expect(screen.getByText("5-hour limit")).toBeTruthy();
    else expect(screen.getByText("Usage history may be incomplete.")).toBeTruthy();
    expect(screen.queryByText("Last known quota")).toBeNull();
    expect(screen.getByText(/30%/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: `Add ${displayName} account…` }));
    await clickAccountButton("Connect an existing profile");
    fireEvent.change(await screen.findByRole("textbox", { name: "Account name" }), {
      target: { value: "Office" },
    });
    await clickAccountButton("Choose folder…");
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("add_provider_account", { provider, name: "Office" }),
    );
    await clickAccountButton("Cancel");
    const disconnect = await screen.findByRole("button", {
      name: `Disconnect ${displayName} account 1`,
    });
    await waitFor(() => expect(disconnect.hasAttribute("disabled")).toBe(false));
    fireEvent.click(disconnect);
    const reconnect = await screen.findByRole("button", {
      name: `Reconnect ${displayName} account 1`,
    });
    expect(screen.getByText(/30%/)).toBeTruthy();
    fireEvent.click(reconnect);
    await screen.findByRole("button", { name: `Disconnect ${displayName} account 1` });
    expect(screen.getByText(/80%/)).toBeTruthy();
  },
);

function openCodexAccounts(accountAdapter?: ProviderAccountsAdapter) {
  render(
    <QueryClientProvider client={new QueryClient()}>
      <SettingsScreen
        accountAdapter={accountAdapter}
        providers={[{ provider: "codex", displayName: "Codex", enabled: true, state: "detected" }]}
        section="providers"
      />
    </QueryClientProvider>,
  );
  fireEvent.click(screen.getByRole("button", { name: "Manage Codex accounts" }));
}

test("a name changes on blur before the save finishes and rolls back if the save fails", async () => {
  const adapter = createPreviewAccounts();
  let finish: ((result: "unavailable") => void) | undefined;
  const rename = vi.fn<ProviderAccountsAdapter["rename"]>(
    () =>
      new Promise((resolve) => {
        finish = resolve;
      }),
  );
  openCodexAccounts({ ...adapter, rename });
  await clickAccountButton("Rename Codex account 1");
  const editor = screen.getByRole("textbox", { name: "Account name" });
  fireEvent.change(editor, { target: { value: "  Personal  " } });
  fireEvent.blur(editor);
  expect(screen.queryByRole("textbox", { name: "Account name" })).toBeNull();
  expect(screen.getByText("Personal")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Disconnect Personal" })).toBeTruthy();
  await waitFor(() => expect(rename).toHaveBeenCalledWith("codex", 1, "Personal"));
  finish?.("unavailable");
  await screen.findByRole("button", { name: "Rename Codex account 1" });
  expect(screen.queryByText("Personal")).toBeNull();
  const row = within(screen.getByRole("group", { name: "Codex account 1" }));
  expect(row.getByRole("alert").textContent).toMatch(/could not save/i);
  expect(rename).toHaveBeenCalledTimes(1);
});

test("blank and unchanged account names leave the saved name intact", async () => {
  const adapter = createPreviewAccounts();
  const rename = vi.fn(adapter.rename);
  openCodexAccounts({ ...adapter, rename });
  for (const value of ["   ", " Codex account 1 "]) {
    await clickAccountButton("Rename Codex account 1");
    const editor = screen.getByRole("textbox", { name: "Account name" });
    fireEvent.change(editor, { target: { value } });
    fireEvent.blur(editor);
    expect(screen.getByRole("button", { name: "Rename Codex account 1" })).toBeTruthy();
  }
  expect(rename).not.toHaveBeenCalled();
});

test("reconnecting a sample account clears its stale quota warning", async () => {
  openCodexAccounts(createPreviewAccounts(undefined, "failed"));
  await screen.findByText(/Could not read the account\./);
  await clickAccountButton("Disconnect Codex account 2");
  await clickAccountButton("Reconnect Codex account 2");
  await screen.findByRole("button", { name: "Disconnect Codex account 2" });
  expect(screen.queryByText(/Could not read the account\./)).toBeNull();
  await clickAccountButton("Add Codex account…");
  await clickAccountButton("Connect an existing profile");
  fireEvent.change(await screen.findByRole("textbox", { name: "Account name" }), {
    target: { value: "Office" },
  });
  await clickAccountButton("Choose folder…");
  await screen.findByRole("button", { name: "Disconnect Office" });
  expect(invoke).not.toHaveBeenCalled();
});

test("rejects account pages larger than the native limit", async () => {
  vi.mocked(invoke).mockResolvedValue({
    status: "available",
    accounts: Array.from({ length: 9 }, (_, index) => ({
      slot: index + 1,
      selected: index === 0,
      managed: false,
      connected: true,
      reading: "complete",
      quota: null,
    })),
    hasMore: false,
  });
  openCodexAccounts();
  await screen.findByText("Could not read the accounts.");
  expect(screen.queryByRole("button", { name: /Disconnect Codex account/ })).toBeNull();
});

test("uses a bounded page in both directions and keeps accounts visible after a failed change", async () => {
  vi.mocked(invoke).mockImplementation(async (command, payload) => {
    if (command !== "get_provider_accounts") return "unavailable";
    const { page } = payload as { page: number };
    return {
      status: "available",
      accounts: [
        {
          slot: page === 0 ? 1 : 9,
          selected: page === 0,
          managed: false,
          connected: page === 0,
          reading: "complete",
          quota: null,
        },
      ],
      hasMore: page === 0,
    };
  });
  openCodexAccounts();
  fireEvent.click(await screen.findByRole("button", { name: "Next Codex accounts" }));
  fireEvent.click(await screen.findByRole("button", { name: "Reconnect Codex account 9" }));
  await screen.findByRole("alert");
  expect(screen.getByText("Disconnected")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Previous Codex accounts" }));
  await screen.findByRole("button", { name: "Disconnect Codex account 1" });
  expect(screen.queryByText("Disconnected")).toBeNull();
});
