import type {
  AccountSummary,
  CodingProvider,
  PanelProviderAccount,
  ProviderSnapshot,
  QuotaLane,
} from "@touchgrass/contracts";

import { validAccountName } from "@/components/screens/settings/provider-account-name";
import type { ProviderAccountsAdapter } from "@/components/screens/settings/provider-accounts";

const pageSize = 8;
const maxDots = 7;

function sampleAccount(
  provider: CodingProvider,
  slot: number,
  weekly: number,
  fiveHour: number | null,
  reading: AccountSummary["reading"] = fiveHour === null ? "partial" : "complete",
): AccountSummary {
  const now = Date.now();
  const lane = (label: string, remaining: number, minutes: number): QuotaLane => ({
    label,
    allowance: 100,
    remaining,
    resetAt: new Date(now + minutes * 60_000).toISOString(),
    unit: "percent",
  });
  const quotaLanes = [lane("Weekly limit", weekly, 4 * 24 * 60)];
  if (fiveHour !== null) quotaLanes.push(lane("5-hour limit", fiveHour, 155));
  return {
    slot,
    name: null,
    selected: false,
    managed: false,
    connected: true,
    reading,
    quota: {
      provider,
      availability: reading === "failed" ? "stale" : "current",
      observedAt: new Date(now).toISOString(),
      quotaLanes,
    },
  };
}

export type PreviewPanelAccounts = {
  panelAccount: (provider: CodingProvider) => {
    account: PanelProviderAccount | null;
    quota: ProviderSnapshot;
  };
  subscribe: (listener: () => void) => () => void;
};

export function createPreviewAccounts(
  confirm?: (provider: CodingProvider, signal?: AbortSignal) => Promise<boolean>,
  secondReading: "complete" | "failed" = "complete",
): ProviderAccountsAdapter & PreviewPanelAccounts {
  const listeners = new Set<() => void>();
  const notify = () => listeners.forEach((listener) => listener());
  const byProvider = {
    codex: [sampleAccount("codex", 1, 74, 62), sampleAccount("codex", 2, 39, 81, secondReading)],
    claude: [
      sampleAccount("claude", 1, 80, null),
      sampleAccount("claude", 2, 65, 27, secondReading),
    ],
    // Kiro has one sign-in and no account management.
    kiro: [] as ReturnType<typeof sampleAccount>[],
  };

  const preferred: Partial<Record<CodingProvider, number>> = {};
  function selected(provider: CodingProvider) {
    return preferred[provider] ?? byProvider[provider].find((account) => account.connected)?.slot;
  }

  function append(provider: CodingProvider, name: string, managed: boolean) {
    const accounts = byProvider[provider];
    accounts.push({
      ...sampleAccount(provider, accounts.length + 1, 94, 100),
      name: name.trim(),
      managed,
    });
    notify();
    return "saved" as const;
  }

  return {
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    panelAccount(provider) {
      const selectedSlot = selected(provider);
      const connected = byProvider[provider].filter((account) => account.connected);
      const index = connected.findIndex((account) => account.slot === selectedSlot);
      const active = connected[index];
      const start = Math.max(
        0,
        Math.min(index - Math.floor(maxDots / 2), connected.length - maxDots),
      );
      return {
        account: active
          ? {
              slot: active.slot,
              name: active.name,
              position: index + 1,
              total: connected.length,
              dots: connected
                .slice(start, start + maxDots)
                .map(({ slot, name }) => ({ slot, name })),
              previousSlot: (connected.at(index - 1) ?? active).slot,
              nextSlot: (connected[(index + 1) % connected.length] ?? active).slot,
            }
          : null,
        quota: active?.quota ?? {
          provider,
          availability: "unavailable",
          quotaLanes: [],
        },
      };
    },
    async read(provider, page) {
      const accounts = byProvider[provider];
      const start = page * pageSize;
      const displayedSlot = selected(provider);
      return {
        status: "available",
        accounts: accounts
          .slice(start, start + pageSize)
          .map((account) =>
            Object.assign({}, account, { selected: account.slot === displayedSlot }),
          ),
        hasMore: accounts.length > start + pageSize,
      };
    },
    async signIn(provider, name, signal) {
      if (!validAccountName(name)) return "unavailable";
      if (signal.aborted) return "cancelled";
      if (confirm && !(await confirm(provider, signal))) return "cancelled";
      if (signal.aborted) return "cancelled";
      return append(provider, name, true);
    },
    async add(provider, name) {
      if (!validAccountName(name)) return "unavailable";
      if (confirm && !(await confirm(provider))) return "cancelled";
      return append(provider, name, false);
    },
    async select(provider, slot) {
      if (!byProvider[provider][slot - 1]?.connected) return "unavailable";
      preferred[provider] = slot;
      notify();
      return "saved";
    },
    async rename(provider, slot, name) {
      const account = byProvider[provider][slot - 1];
      if (!account || !validAccountName(name)) return "unavailable";
      byProvider[provider][slot - 1] = { ...account, name: name.trim() };
      notify();
      return "saved";
    },
    async copyLaunchCommand(provider, slot) {
      const account = byProvider[provider][slot - 1];
      return account?.managed && account.connected ? "saved" : "unavailable";
    },
    async setConnected(provider, slot, connected) {
      const accounts = byProvider[provider];
      const account = accounts[slot - 1];
      if (!account) return "unavailable";
      const next = { ...account, connected };
      if (connected && next.quota?.availability === "stale") {
        next.reading = "complete";
        next.quota = {
          ...next.quota,
          availability: "current",
          observedAt: new Date().toISOString(),
        };
      }
      accounts[slot - 1] = next;
      if (!connected && preferred[provider] === slot) delete preferred[provider];
      notify();
      return "saved";
    },
  };
}
