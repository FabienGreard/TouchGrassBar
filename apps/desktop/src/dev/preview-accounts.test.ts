import { providerAccountsSchema } from "@touchgrass/contracts";
import { assert, expect, test, vi } from "vitest";

import { createPreviewAccounts } from "./preview-accounts";

test.each(["claude", "codex"] as const)(
  "adds a named %s sign-in without changing the displayed account",
  async (provider) => {
    const adapter = createPreviewAccounts();
    expect(await adapter.signIn(provider, "  Work  ", new AbortController().signal)).toBe("saved");
    expect(await adapter.read(provider, 0)).toMatchObject({
      accounts: [
        { slot: 1, selected: true, managed: false },
        { slot: 2, selected: false, managed: false },
        { slot: 3, name: "Work", selected: false, managed: true, connected: true },
      ],
    });
  },
);

test("the viewer selects a single connected account across pages and falls back on disconnect", async () => {
  const adapter = createPreviewAccounts();
  for (let slot = 3; slot <= 9; slot++) await adapter.add("codex", "Account " + slot);
  expect(await adapter.select("codex", 9)).toBe("saved");
  const first = await adapter.read("codex", 0);
  assert(first.status === "available");
  expect(first.accounts.some((account) => account.selected)).toBe(false);
  expect(await adapter.read("codex", 1)).toMatchObject({
    accounts: [{ name: "Account 9", selected: true, managed: false }],
  });
  await adapter.setConnected("codex", 9, false);
  expect(await adapter.select("codex", 9)).toBe("unavailable");
  await adapter.setConnected("codex", 9, true);
  const fallback = await adapter.read("codex", 0);
  assert(fallback.status === "available");
  expect(fallback.accounts[0]?.selected).toBe(true);
  expect(await adapter.read("codex", 1)).toMatchObject({ accounts: [{ selected: false }] });
});

test("the viewer renames valid accounts and only simulates launch commands for managed profiles", async () => {
  const adapter = createPreviewAccounts();
  expect(await adapter.rename("claude", 1, "   ")).toBe("unavailable");
  expect(await adapter.rename("claude", 1, "Personal")).toBe("saved");
  expect(await adapter.copyLaunchCommand("claude", 1)).toBe("unavailable");
  await adapter.signIn("claude", "Work", new AbortController().signal);
  expect(await adapter.copyLaunchCommand("claude", 3)).toBe("saved");
  expect(await adapter.read("claude", 0)).toMatchObject({
    accounts: [{ name: "Personal" }, { slot: 2 }, { name: "Work" }],
  });
});

test.each(["codex", "claude"] as const)(
  "keeps the last known %s quota until the account reconnects",
  async (provider) => {
    const adapter = createPreviewAccounts(undefined, "failed");
    const initial = providerAccountsSchema.parse(await adapter.read(provider, 0));
    assert(initial.status === "available");
    const [active, failed] = initial.accounts;
    expect(active).toMatchObject({
      slot: 1,
      connected: true,
      reading: provider === "claude" ? "partial" : "complete",
      quota: { provider, availability: "current" },
    });
    if (provider === "claude") {
      expect(active?.quota?.quotaLanes).toMatchObject([{ label: "Weekly limit", remaining: 80 }]);
    }
    expect(failed).toMatchObject({
      slot: 2,
      connected: true,
      reading: "failed",
      quota: { provider, availability: "stale" },
    });
    expect(failed?.quota?.quotaLanes).toHaveLength(2);
    await adapter.setConnected(provider, 2, false);
    expect(await adapter.read(provider, 0)).toMatchObject({
      accounts: [active, { ...failed, connected: false }],
    });
    await adapter.setConnected(provider, 2, true);
    expect(await adapter.read(provider, 0)).toMatchObject({
      accounts: [
        active,
        {
          connected: true,
          reading: "complete",
          quota: { availability: "current", quotaLanes: failed?.quota?.quotaLanes },
        },
      ],
    });
  },
);

test("aborting a sign-in ignores a late sample confirmation", async () => {
  const adapter = createPreviewAccounts(async () => true);
  const before = await adapter.read("codex", 0);
  const controller = new AbortController();
  const pending = adapter.signIn("codex", "Personal", controller.signal);
  controller.abort();
  expect(await pending).toBe("cancelled");
  expect(await adapter.read("codex", 0)).toEqual(before);
});

test("cancelling the folder picker leaves the account list unchanged", async () => {
  const pickFolder = vi.fn().mockResolvedValue(false);
  const adapter = createPreviewAccounts(pickFolder);
  const before = await adapter.read("claude", 0);
  expect(await adapter.add("claude", "Work")).toBe("cancelled");
  expect(pickFolder).toHaveBeenCalledWith("claude");
  expect(await adapter.read("claude", 0)).toEqual(before);
});

test("paginates added accounts within one provider and one preview", async () => {
  const adapter = createPreviewAccounts(async () => true);
  const claude = await adapter.read("claude", 0);
  for (let slot = 3; slot <= 9; slot++) {
    expect(await adapter.add("codex", "Work " + slot)).toBe("saved");
  }
  const first = providerAccountsSchema.parse(await adapter.read("codex", 0));
  assert(first.status === "available");
  expect(first.hasMore).toBe(true);
  expect(first.accounts).toHaveLength(8);
  expect(await adapter.read("codex", 1)).toMatchObject({
    status: "available",
    hasMore: false,
    accounts: [{ slot: 9, connected: true, reading: "complete" }],
  });
  expect(await adapter.read("claude", 0)).toEqual(claude);
  expect(await createPreviewAccounts().read("codex", 1)).toMatchObject({ accounts: [] });
});
