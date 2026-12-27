import { DirectAggregate } from "@convex-dev/aggregate";
import type { GenericId } from "convex/values";

import { components } from "../_generated/api";

export type DoomerboardKey = [number, string];

export const doomerboard = new DirectAggregate<{
  Id: GenericId<"publicUsages">;
  Key: DoomerboardKey;
  Namespace: string;
}>(components.doomerboard, {
  // Keep the existing unnamed trees. The Board Key selects the namespace.
  name: undefined,
});

export function doomerboardKey(tokenScore: number, touchGrassId: string): DoomerboardKey {
  return [-tokenScore, touchGrassId];
}
