// @vitest-environment happy-dom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { invoke } from "@tauri-apps/api/core";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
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
    await clickAccountButton("Use sample folder");
    await clickAccountButton(`Disconnect ${name} account 3`);
    await clickAccountButton(`Reconnect ${name} account 3`);
    await screen.findByRole("button", { name: `Disconnect ${name} account 3` });
  }
  expect(screen.getAllByText(/Weekly limit .*% left/)).toHaveLength(6);
  expect(invoke).not.toHaveBeenCalled();
});

test.each(["codex", "claude"] as const)(
  "keeps each %s account visible through cancellation, disconnect, and reconnect",
  async (provider) => {
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    const displayName = provider === "codex" ? "Codex" : "Claude";
    const accounts = [1, 2].map((slot) => ({
      slot,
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
    expect(screen.getByText("Some account data is unavailable.")).toBeTruthy();
    expect(screen.queryByText("Last known quota")).toBeNull();
    expect(screen.getByText(/30%/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: `Add ${displayName} account…` }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("add_provider_account", { provider }));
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

test("reconnecting a sample account clears its stale quota warning", async () => {
  openCodexAccounts(createPreviewAccounts());
  await screen.findByText(/Could not read the account\./);
  await clickAccountButton("Disconnect Codex account 2");
  await clickAccountButton("Reconnect Codex account 2");
  await screen.findByRole("button", { name: "Disconnect Codex account 2" });
  expect(screen.queryByText(/Could not read the account\./)).toBeNull();
  await clickAccountButton("Add Codex account…");
  await screen.findByRole("button", { name: "Disconnect Codex account 3" });
  expect(invoke).not.toHaveBeenCalled();
});

test("rejects account pages larger than the native limit", async () => {
  vi.mocked(invoke).mockResolvedValue({
    status: "available",
    accounts: Array.from({ length: 9 }, (_, index) => ({
      slot: index + 1,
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
        { slot: page === 0 ? 1 : 9, connected: page === 0, reading: "complete", quota: null },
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
