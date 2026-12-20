import type { ComputerUsageView } from "@touchgrass/contracts";

import type { DoomerboardRow } from "@/components/panel/doomerboard";
import { previewDoomerboardRows, previewMillions } from "@/dev/panel-fixtures";
import type { DoomerboardQuery } from "@/native-state/doomerboard-query";

const usage = (share: number) =>
  (["codex", "claude", "combined"] as const).flatMap((scope) =>
    ([1, 7, 30] as const).map((windowDays) => ({
      observedTokens: Math.round(previewMillions[scope][windowDays] * share * 1_000_000),
      scope,
      windowDays,
    })),
  );
const total = usage(1.2).map(({ scope, windowDays, observedTokens }) => ({
  scope,
  windowDays,
  observedTokens,
  apiEquivalentCostUsd: (observedTokens / 1_000_000) * 3,
}));

// The first computer has the local preview records. The second adds a fifth of them.
export const previewComputerUsage: ComputerUsageView = {
  computers: [
    { current: true, generation: 1, platform: "macos", usage: usage(1) },
    { current: false, generation: 2, platform: "linux", usage: usage(0.2) },
  ],
  contractVersion: 1,
  status: "ready",
  total,
};

// Show the Profile total on the leaderboard too.
export function previewComputerRows(
  query: DoomerboardQuery,
  friends: readonly DoomerboardRow[],
): readonly DoomerboardRow[] {
  const score = total.find(
    (row) => row.scope === query.scope && row.windowDays === query.windowDays,
  );
  const rows = [...previewDoomerboardRows(query, score?.observedTokens)];
  const index = rows.findIndex((row) => row.note === "YOU");
  const own = rows[index];
  if (score && own) {
    rows[index] = {
      ...own,
      apiEquivalentCost: `≈ $${score.apiEquivalentCostUsd.toFixed(2)}`,
      observedTokens: score.observedTokens,
      tokenScore: `${Number((score.observedTokens / 1_000_000).toFixed(1))}M`,
    };
  }
  if (query.audience === "global") return rows;
  const ids = new Set(friends.map((row) => row.touchGrassId));
  const ranked: DoomerboardRow[] = [];
  for (const row of rows) {
    if (ids.has(row.touchGrassId)) ranked.push({ ...row, rank: ranked.length + 1 });
  }
  return ranked;
}
