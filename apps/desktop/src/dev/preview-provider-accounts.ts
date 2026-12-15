import type { AccountSummary, CodingProvider } from "@touchgrass/contracts";

import type { providerAccounts } from "@/native-state/tauri-provider-accounts-adapter";

const pageSize = 8;

function sampleAccount(provider: CodingProvider, slot: number): AccountSummary {
  const now = Date.now();
  const remaining = ((provider === "codex" ? 61 : 34) + slot * 17) % 100;
  return {
    slot,
    connected: true,
    reading: "complete",
    quota: {
      provider,
      availability: "current",
      observedAt: new Date(now).toISOString(),
      quotaLanes: [
        {
          label: "5-hour limit",
          unit: "percent",
          allowance: 100,
          remaining,
          resetAt: new Date(now + 2 * 60 * 60_000).toISOString(),
        },
        {
          label: "Weekly limit",
          unit: "percent",
          allowance: 100,
          remaining: (remaining + 48) % 100,
          resetAt: new Date(now + 3 * 24 * 60 * 60_000).toISOString(),
        },
      ],
    },
  };
}

export function createPreviewProviderAccounts(): typeof providerAccounts {
  const samples = {
    codex: [sampleAccount("codex", 1), sampleAccount("codex", 2)],
    claude: [sampleAccount("claude", 1), sampleAccount("claude", 2)],
  };
  return {
    async read(provider, page) {
      const accounts = samples[provider];
      const start = page * pageSize;
      return {
        status: "available",
        accounts: accounts.slice(start, start + pageSize),
        hasMore: accounts.length > start + pageSize,
      };
    },
    async add(provider) {
      const accounts = samples[provider];
      accounts.push(sampleAccount(provider, accounts.length + 1));
      return "saved";
    },
    async setConnected(provider, slot, connected) {
      const accounts = samples[provider];
      const account = accounts[slot - 1];
      if (!account) return "unavailable";
      accounts[slot - 1] = { ...account, connected };
      return "saved";
    },
  };
}
