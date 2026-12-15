import type { AccountSummary, CodingProvider, QuotaLane } from "@touchgrass/contracts";

import type { ProviderAccountsAdapter } from "@/components/screens/settings/provider-accounts";

const pageSize = 8;

function sampleAccount(
  provider: CodingProvider,
  slot: number,
  weekly: number,
  fiveHour: number,
  reading: "complete" | "failed" = "complete",
): AccountSummary {
  const now = Date.now();
  const lane = (label: string, remaining: number, minutes: number): QuotaLane => ({
    label,
    allowance: 100,
    remaining,
    resetAt: new Date(now + minutes * 60_000).toISOString(),
    unit: "percent",
  });
  return {
    slot,
    connected: true,
    reading,
    quota: {
      provider,
      availability: reading === "failed" ? "stale" : "current",
      observedAt: new Date(now).toISOString(),
      quotaLanes: [lane("Weekly limit", weekly, 4 * 24 * 60), lane("5-hour limit", fiveHour, 155)],
    },
  };
}

export function createPreviewAccounts(
  pickFolder?: (provider: CodingProvider) => Promise<boolean>,
): ProviderAccountsAdapter {
  const byProvider = {
    codex: [sampleAccount("codex", 1, 74, 62), sampleAccount("codex", 2, 39, 81, "failed")],
    claude: [sampleAccount("claude", 1, 18, 43), sampleAccount("claude", 2, 65, 27, "failed")],
  };

  return {
    async read(provider, page) {
      const accounts = byProvider[provider];
      const start = page * pageSize;
      return {
        status: "available",
        accounts: accounts.slice(start, start + pageSize),
        hasMore: accounts.length > start + pageSize,
      };
    },
    async add(provider) {
      if (pickFolder && !(await pickFolder(provider))) return "cancelled";
      const accounts = byProvider[provider];
      accounts.push(sampleAccount(provider, accounts.length + 1, 94, 100));
      return "saved";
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
      return "saved";
    },
  };
}
