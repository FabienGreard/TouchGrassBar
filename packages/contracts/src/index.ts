export * from "./native.generated";
export * from "./diagnostics";

import * as z from "zod";

export const tokenmaxxerSchema = z
  .object({
    touchGrassId: z.string().regex(/^TG-[23456789ABCDEFGHJKLMNPQRSTUVWXYZ]{6}$/),
    displayName: z.string().trim().min(1).max(40),
  })
  .strict();

export const doomerboardRowSchema = tokenmaxxerSchema
  .extend({
    rank: z.number().int().positive(),
    tokenScore: z.number().int().positive(),
    apiEquivalentCostUsd: z.number().nonnegative().nullable(),
  })
  .strict();

export type Tokenmaxxer = z.infer<typeof tokenmaxxerSchema>;
export type DoomerboardRow = z.infer<typeof doomerboardRowSchema>;

import type { CodingProvider } from "./native.generated";

/**
 * Whether a provider reports token counts. Kiro reports only credits, so it has
 * a quota card but stays out of Observed Usage and the Doomerboard. This matches
 * `CodingProvider::tracks_tokens` in the native core.
 */
export function providerTracksTokens(provider: CodingProvider): boolean {
  return provider !== "kiro";
}
