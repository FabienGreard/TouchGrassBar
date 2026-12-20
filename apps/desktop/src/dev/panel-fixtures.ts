import type { CurrentProfile, DoomerboardRow } from "@/components/panel/doomerboard";

import type { DoomerboardQuery } from "@/native-state/doomerboard-query";

export const currentDoomerboardRows = [
  {
    apiEquivalentCost: "≈ $214.96",
    displayName: "laura",
    note: "ABSOLUTELY FINE",
    rank: 1,
    tokenScore: "18.2M",
    touchGrassId: "#TG-4COLD7",
  },
  {
    apiEquivalentCost: "≈ $151.84",
    displayName: "Fabien",
    note: "YOU",
    rank: 2,
    observedTokens: 14_800_000,
    tokenScore: "14.8M",
    touchGrassId: "#TG-7K4P9D",
  },
  {
    apiEquivalentCost: "≈ $108.03",
    displayName: "max",
    note: "STILL ONLINE",
    rank: 3,
    tokenScore: "9.1M",
    touchGrassId: "#TG-BURN42",
  },
  {
    apiEquivalentCost: "≈ $92.41",
    displayName: "nora",
    rank: 4,
    tokenScore: "7.8M",
    touchGrassId: "#TG-NULL77",
  },
  {
    apiEquivalentCost: "≈ $75.86",
    displayName: "eli",
    rank: 5,
    tokenScore: "6.4M",
    touchGrassId: "#TG-LOOP55",
  },
  {
    apiEquivalentCost: "≈ $58.07",
    displayName: "mia",
    rank: 6,
    tokenScore: "4.9M",
    touchGrassId: "#TG-DIM420",
  },
  {
    apiEquivalentCost: "≈ $45.04",
    displayName: "theo",
    rank: 7,
    tokenScore: "3.8M",
    touchGrassId: "#TG-GRASS7",
  },
  {
    apiEquivalentCost: "≈ $28.44",
    displayName: "zara",
    rank: 8,
    tokenScore: "2.4M",
    touchGrassId: "#TG-SLEEP8",
  },
] as const satisfies readonly DoomerboardRow[];

// Match the personal usage totals in the browser preview for every selection.
export const previewMillions = {
  combined: { 1: 14.8, 7: 79.4, 30: 304.6 },
  codex: { 1: 12.8, 7: 71.4, 30: 284.6 },
  claude: { 1: 2, 7: 8, 30: 20 },
} as const;

export function previewDoomerboardRows(
  { scope, windowDays }: DoomerboardQuery,
  profileTokens?: number,
): readonly DoomerboardRow[] {
  if (scope === "combined" && windowDays === 1) return currentDoomerboardRows;
  const tokens =
    profileTokens === undefined ? previewMillions[scope][windowDays] : profileTokens / 1_000_000;
  const selfRank = { 1: 2, 7: 1, 30: 3 }[windowDays];
  const rows = [...currentDoomerboardRows];
  rows.splice(1, 1);
  rows.splice(selfRank - 1, 0, currentDoomerboardRows[1]);
  return rows.map((row, index) => {
    const rank = index + 1;
    const millions = tokens * 1.2 ** (selfRank - rank);
    const entry: DoomerboardRow = {
      displayName: row.displayName,
      touchGrassId: row.touchGrassId,
      rank,
      tokenScore: `${Number(millions.toFixed(1))}M`,
    };
    if (rank === selfRank) {
      entry.note = "YOU";
      entry.observedTokens = Math.round(tokens * 1_000_000);
    }
    return entry;
  });
}

export const myTokenmaxxerRows = [
  {
    apiEquivalentCost: "≈ $151.84",
    displayName: "Fabien",
    note: "YOU",
    rank: 1,
    tokenScore: "12.8M",
    touchGrassId: "#TG-7K4P9D",
  },
  {
    apiEquivalentCost: "≈ $108.03",
    displayName: "max",
    note: "TOUCH GRASS?",
    rank: 2,
    tokenScore: "9.1M",
    touchGrassId: "#TG-BURN42",
  },
  {
    apiEquivalentCost: "≈ $92.41",
    displayName: "nora",
    note: "STILL ONLINE",
    rank: 3,
    tokenScore: "7.8M",
    touchGrassId: "#TG-NULL77",
  },
  {
    apiEquivalentCost: "≈ $75.86",
    displayName: "eli",
    rank: 4,
    tokenScore: "6.4M",
    touchGrassId: "#TG-LOOP55",
  },
  {
    apiEquivalentCost: "≈ $58.07",
    displayName: "mia",
    rank: 5,
    tokenScore: "4.9M",
    touchGrassId: "#TG-DIM420",
  },
] as const satisfies readonly DoomerboardRow[];

export const currentProfile = {
  displayName: "Fabien",
  touchGrassId: "#TG-7K4P9D",
} as const satisfies CurrentProfile;
