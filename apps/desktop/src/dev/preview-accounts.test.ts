import { providerAccountsSchema } from "@touchgrass/contracts";
import { assert, expect, test, vi } from "vitest";

import { createPreviewAccounts } from "./preview-accounts";

test.each(["codex", "claude"] as const)(
  "keeps the last known %s quota until the account reconnects",
  async (provider) => {
    const adapter = createPreviewAccounts();
    const initial = providerAccountsSchema.parse(await adapter.read(provider, 0));
    assert(initial.status === "available");
    const [active, failed] = initial.accounts;
    expect(active).toMatchObject({
      slot: 1,
      connected: true,
      reading: "complete",
      quota: { provider, availability: "current" },
    });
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

test("cancelling the folder picker leaves the account list unchanged", async () => {
  const pickFolder = vi.fn().mockResolvedValue(false);
  const adapter = createPreviewAccounts(pickFolder);
  const before = await adapter.read("claude", 0);
  expect(await adapter.add("claude")).toBe("cancelled");
  expect(pickFolder).toHaveBeenCalledWith("claude");
  expect(await adapter.read("claude", 0)).toEqual(before);
});

test("paginates added accounts within one provider and one preview", async () => {
  const adapter = createPreviewAccounts(async () => true);
  const claude = await adapter.read("claude", 0);
  for (let slot = 3; slot <= 9; slot++) {
    expect(await adapter.add("codex")).toBe("saved");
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
