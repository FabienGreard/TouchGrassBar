import { renderToStaticMarkup } from "react-dom/server";
import type { ProviderPresentation } from "@touchgrass/contracts";
import { describe, expect, test } from "vitest";

import { ProviderCard } from "@/components/panel/provider-card";

function unavailableProvider(scanStatus: "indexing" | "unavailable") {
  return {
    displayName: "Claude",
    presence: "not-detected",
    provider: "claude",
    quota: {
      availability: "unavailable",
      provider: "claude",
      quotaLanes: [],
    },
    usage: {
      scanStatus,
      sevenDays: { availability: "unavailable" },
      thirtyDays: { availability: "unavailable" },
      today: { availability: "unavailable" },
    },
  } as const satisfies ProviderPresentation;
}

function cachedProvider() {
  return {
    ...unavailableProvider("indexing"),
    presence: "detected",
    quota: {
      availability: "current",
      observedAt: "2026-08-08T12:00:00Z",
      provider: "claude",
      quotaLanes: [
        {
          allowance: 100,
          label: "Weekly limit",
          remaining: 50,
          resetAt: null,
          unit: "percent",
        },
      ],
    },
  } as const satisfies ProviderPresentation;
}

function staleExpiredProvider() {
  return {
    ...cachedProvider(),
    quota: {
      ...cachedProvider().quota,
      availability: "stale",
      quotaLanes: [
        {
          allowance: 100,
          label: "Weekly limit",
          remaining: 50,
          resetAt: "2026-08-08T11:00:00Z",
          unit: "percent",
        },
      ],
    },
  } as const satisfies ProviderPresentation;
}

function cachedUsageProvider() {
  return {
    ...unavailableProvider("indexing"),
    presence: "detected",
    usage: {
      ...unavailableProvider("indexing").usage,
      today: {
        availability: "current",
        coverage: "complete",
        evidenceBasis: "locally-derived",
        observedAt: "2026-08-08T12:00:00Z",
        observedTokens: 60,
      },
    },
  } as const satisfies ProviderPresentation;
}

describe("provider card", () => {
  test("announces indexing without a loading pulse", () => {
    const markup = renderToStaticMarkup(
      <ProviderCard presentation={unavailableProvider("indexing")} />,
    );

    expect(markup).toContain('aria-busy="true"');
    expect(markup).not.toContain("animate-pulse");
    expect(markup).toContain("Refreshing Claude…");
    expect(markup).toContain("Checking quota…");
  });

  test.each([
    ["not-detected", "Not found on this Mac", null],
    ["unavailable", "Could not check access to Claude", "Try refreshing."],
    ["detected", "Quota unavailable", "Check your Claude sign-in, then refresh."],
  ] as const)("explains missing quota when presence is %s", (presence, status, hint) => {
    const markup = renderToStaticMarkup(
      <ProviderCard presentation={{ ...unavailableProvider("unavailable"), presence }} />,
    );

    const [header, meter] = markup.split("</header>");
    expect(header).toContain(status);
    if (hint) expect(meter).toContain(hint);
    expect(markup).not.toContain('data-slot="quota-progress"');
    expect(markup).not.toContain("aria-busy");
    expect(markup).not.toContain("animate-pulse");
    expect(markup).not.toContain("Refreshing Claude…");
  });

  test("shows cached quota without a loading pulse", () => {
    const markup = renderToStaticMarkup(<ProviderCard presentation={cachedProvider()} />);

    expect(markup).not.toContain("aria-busy");
    expect(markup).not.toContain("animate-pulse");
    expect(markup).toContain("Weekly limit");
    expect(markup).toContain("50%");
  });

  test("shows stale expired quota without exposing cache state", () => {
    const markup = renderToStaticMarkup(
      <ProviderCard
        presentation={staleExpiredProvider()}
        referenceTime="2026-08-08T12:00:00Z"
        timeZone="UTC"
      />,
    );

    expect(markup).toContain("Weekly limit");
    expect(markup).toContain("Weekly limit · reset Sat 8 Aug, 11:00");
    expect(markup).toContain("50%");
    expect(markup).not.toContain(" · stale");
    expect(markup).not.toContain("quota stale");
    expect(markup).not.toContain("0m left");
    expect(markup).not.toContain("expired");
  });

  test("shows the used share when asked", () => {
    const presentation = {
      ...cachedProvider(),
      quota: {
        ...cachedProvider().quota,
        quotaLanes: [{ ...cachedProvider().quota.quotaLanes[0], remaining: 14 }],
      },
    } as const satisfies ProviderPresentation;

    const remaining = renderToStaticMarkup(<ProviderCard presentation={presentation} />);
    expect(remaining).toContain("14%");
    expect(remaining).toContain("Claude quota 14 percent remaining");

    const used = renderToStaticMarkup(
      <ProviderCard presentation={presentation} quotaDisplay="used" />,
    );
    expect(used).toContain("86%");
    expect(used).toContain("Claude quota 86 percent used");
    expect(used).toContain('data-quota-value="86"');
  });

  test("does not show a loading pulse when only cached Observed Usage is available", () => {
    const markup = renderToStaticMarkup(<ProviderCard presentation={cachedUsageProvider()} />);

    expect(markup).not.toContain("aria-busy");
    expect(markup).not.toContain("animate-pulse");
    expect(markup).not.toContain("Refreshing Claude…");
  });
});
