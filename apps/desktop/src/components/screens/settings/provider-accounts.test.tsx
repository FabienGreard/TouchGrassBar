// @vitest-environment happy-dom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { invoke } from "@tauri-apps/api/core";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";

import { SettingsScreen } from "./settings-screen";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.resetAllMocks();
});

test.each(["codex", "claude"] as const)(
  "keeps each %s account visible through cancellation, disconnect, and reconnect",
  async (provider) => {
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    const displayName = provider === "codex" ? "Codex" : "Claude";
    const accounts = [1, 2].map((slot) => ({
      slot,
      connected: true,
      failed: slot === 1,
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
      if (command === "get_provider_accounts") return structuredClone(accounts);
      return undefined;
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
    await screen.findByText(/Data incomplete/);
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
