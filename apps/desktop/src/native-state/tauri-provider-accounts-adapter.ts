import { invoke } from "@tauri-apps/api/core";
import { providerAccountsSchema, type CodingProvider } from "@touchgrass/contracts";

async function request(command: string, payload: Record<string, unknown>) {
  try {
    return await invoke<unknown>(command, payload);
  } catch {
    throw new Error("Provider accounts unavailable");
  }
}

export const providerAccounts = {
  async read(provider: CodingProvider) {
    const result = providerAccountsSchema.safeParse(
      await request("get_provider_accounts", { provider }),
    );
    if (
      !result.success ||
      result.data.some((account) => account.quota && account.quota.provider !== provider)
    ) {
      throw new Error("Provider accounts unavailable");
    }
    return result.data;
  },
  add(provider: CodingProvider) {
    return request("add_provider_account", { provider });
  },
  setConnected(provider: CodingProvider, slot: number, connected: boolean) {
    return request("set_provider_account_connected", { provider, slot, connected });
  },
};
