import type { TestConvex } from "convex-test";
import { expect } from "vitest";

import { createAuthWithRequestIp } from "../convex/auth";
import type schema from "../convex/schema";

export const DEFAULT_PLATFORM_IP = "203.0.113.10";

export async function authFetch(
  t: TestConvex<typeof schema>,
  path: string,
  init: RequestInit,
  platformIp = DEFAULT_PLATFORM_IP,
) {
  const result = await t.action(async (ctx) => {
    const auth = createAuthWithRequestIp(ctx, async () => platformIp);
    const response = await auth.handler(new Request(`https://example.convex.site${path}`, init));
    return {
      body: await response.text(),
      headers: Array.from(response.headers.entries()),
      status: response.status,
    };
  });
  return new Response(result.body, {
    headers: result.headers,
    status: result.status,
  });
}

export function bearer(token: string) {
  return { authorization: `Bearer ${token}` };
}

export function jwtPayload(token: string) {
  const encoded = token.split(".")[1];
  if (!encoded) throw new Error("JWT payload is missing");
  const normalized = encoded.replaceAll("-", "+").replaceAll("_", "/");
  const padded = normalized.padEnd(Math.ceil(normalized.length / 4) * 4, "=");
  return JSON.parse(atob(padded)) as { sessionId?: unknown; sub?: unknown };
}

export async function json(response: Response) {
  return (await response.json()) as Record<string, unknown>;
}

export function macPairing(t: TestConvex<typeof schema>, touchGrassId: string) {
  const second = { activeMacGeneration: 2, installationCredential: "B".repeat(52) };
  const pairingCode = "Q".repeat(24);
  const connect = (installationCredential: string, code?: string) =>
    authFetch(t, code ? "/api/auth/touchgrass/mac" : "/api/auth/touchgrass/mac/session", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        pairingCode: code,
        touchGrassId,
        installationCredential,
      }),
    });
  const session = async (token: unknown) => {
    const linkedToken = await authFetch(t, "/api/auth/convex/token", {
      headers: bearer(String(token)),
    });
    expect(linkedToken.status).toBe(200);
    const payload = jwtPayload(String((await json(linkedToken)).token));
    return t.withIdentity({
      sessionId: String(payload.sessionId),
      subject: String(payload.sub),
      tokenIdentifier: `touchgrass|${String(payload.sub)}`,
    });
  };
  return { connect, session, second, pairingCode };
}
