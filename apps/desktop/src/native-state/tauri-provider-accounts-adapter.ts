import { invoke } from "@tauri-apps/api/core";
import {
  providerAccountChangeSchema,
  providerAccountsSchema,
  type CodingProvider,
} from "@touchgrass/contracts";

async function request(command: string, payload: Record<string, unknown>) {
  try {
    return await invoke<unknown>(command, payload);
  } catch {
    return null;
  }
}

async function change(command: string, payload: Record<string, unknown>) {
  const result = providerAccountChangeSchema.safeParse(await request(command, payload));
  return result.success ? result.data : "unavailable";
}

export const providerAccounts = {
  async read(provider: CodingProvider, page: number) {
    const result = providerAccountsSchema.safeParse(
      await request("get_provider_accounts", { provider, page }),
    );
    if (
      !result.success ||
      result.data.status === "unavailable" ||
      result.data.accounts.some((account) => account.quota && account.quota.provider !== provider)
    ) {
      return { status: "unavailable" } as const;
    }
    return result.data;
  },
  add(provider: CodingProvider, name: string) {
    return change("add_provider_account", { provider, name });
  },
  async signIn(provider: CodingProvider, name: string, signal: AbortSignal) {
    if (signal.aborted) return "cancelled" as const;
    const requestId = crypto.randomUUID();
    const cancel = () => void request("cancel_provider_sign_in", { requestId });
    signal.addEventListener("abort", cancel, { once: true });
    try {
      return await change("sign_in_provider_account", { provider, name, requestId });
    } finally {
      signal.removeEventListener("abort", cancel);
    }
  },
  select(provider: CodingProvider, slot: number) {
    return change("select_provider_account", { provider, slot });
  },
  rename(provider: CodingProvider, slot: number, name: string) {
    return change("rename_provider_account", { provider, slot, name });
  },
  copyLaunchCommand(provider: CodingProvider, slot: number) {
    return change("copy_provider_launch_command", { provider, slot });
  },
  setConnected(provider: CodingProvider, slot: number, connected: boolean) {
    return change("set_provider_account_connected", { provider, slot, connected });
  },
};
