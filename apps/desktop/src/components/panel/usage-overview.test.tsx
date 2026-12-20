import { sanitizedDesktopStateSchema } from "@touchgrass/contracts";
// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, test } from "vitest";
import type { ComputerUsageView, UsagePeriods } from "@touchgrass/contracts";
import { UsageOverview } from "./usage-overview";
import { createBrowserSanitizedDesktopStateAdapter } from "@/dev/browser-sanitized-desktop-state-adapter";

afterEach(cleanup);
const unavailable: UsagePeriods = {
  scanStatus: "unavailable",
  today: { availability: "unavailable" },
  sevenDays: { availability: "unavailable" },
  thirtyDays: { availability: "unavailable" },
};

test("keeps the chart frame and footer mounted without data", () => {
  const view = render(<UsageOverview usage={unavailable} />);
  expect(view.container.querySelector(".usage-plot")).not.toBeNull();
  expect(view.container.querySelector(".usage-dates")).not.toBeNull();
  expect(view.container.querySelector(".usage-footer")).not.toBeNull();
});
async function usageProps(referenceAt = "2026-09-11T16:25:00Z") {
  const result = await createBrowserSanitizedDesktopStateAdapter(
    "current",
    () => new Date(referenceAt),
  ).readSnapshot();
  if (!result.ok) throw new Error("fixture unavailable");
  const state = sanitizedDesktopStateSchema.parse(result.value);
  return { usage: state.combinedUsage, providers: state.providers, history: state.usageHistory };
}
async function populated() {
  return render(<UsageOverview {...await usageProps()} />);
}
async function select(label: string, value: string) {
  fireEvent.pointerDown(screen.getByRole("button", { name: `Select Usage ${label}` }), {
    button: 0,
    ctrlKey: false,
    pointerType: "mouse",
  });
  fireEvent.click(await screen.findByRole("menuitemradio", { name: value }));
}

test("defaults to Combined and Today with the model below the chart", async () => {
  const view = await populated();
  expect(screen.getByRole("button", { name: "Select Usage period" }).textContent).toBe("Today");
  expect(screen.getByRole("button", { name: "Select Usage provider" }).textContent).toBe(
    "Combined",
  );
  expect(screen.getByLabelText("14,800,000 tokens")).toBeTruthy();
  expect(view.container.querySelectorAll(".usage-column")).toHaveLength(17);
  expect(view.container.querySelector(".usage-footer")?.textContent).toContain("GPT 5.6 Sol");
  expect(screen.queryByRole("heading", { name: "Usage" })).toBeNull();
  expect(view.container.querySelector('[data-slot="metric-gauge"]')).toBeNull();
});

test("provider and period change all values; focused detail has cost, model and provider split", async () => {
  const view = await populated();
  fireEvent.focus(view.container.querySelector(".usage-column:last-of-type")!);
  expect(screen.getByRole("tooltip").textContent).toContain("API equivalent");
  expect(screen.getByRole("tooltip").textContent).not.toContain("≈ $44.86");
  expect(screen.getByRole("tooltip").textContent).toContain("16:00–17:00 UTC");
  expect(screen.getByRole("tooltip").textContent).toContain("GPT 5.6 Sol");
  expect(screen.getByRole("tooltip").textContent).toContain("Claude");
  fireEvent.keyDown(view.container.querySelector(".usage-column:last-of-type")!, { key: "Escape" });
  expect(screen.queryByRole("tooltip")).toBeNull();
  await select("period", "30 days");
  expect(screen.getByLabelText("304,600,000 tokens")).toBeTruthy();
  expect(view.container.querySelectorAll(".usage-column")).toHaveLength(30);
  expect(view.container.querySelector(".usage-footer")?.textContent).toContain("GPT 5.5");
  await select("provider", "Claude");
  expect(screen.getByLabelText("20,000,000 tokens")).toBeTruthy();
  expect(view.container.querySelector(".usage-footer")?.textContent).toContain("Claude Sonnet 4.6");
  expect(screen.queryByLabelText("Providers")).toBeNull();
  fireEvent.focus(view.container.querySelector(".usage-column:last-of-type")!);
  expect(within(screen.getByRole("tooltip")).getByText("≈ $6.25 API equivalent")).toBeTruthy();
  expect(screen.getByRole("tooltip").textContent).toContain("Claude Opus 4.6");
  await select("period", "7 days");
  expect(screen.getByLabelText("8,000,000 tokens")).toBeTruthy();
  expect(view.container.querySelectorAll(".usage-column")).toHaveLength(7);
});

test("missing history stays unavailable and indexing does not become a zero", () => {
  render(<UsageOverview usage={{ ...unavailable, scanStatus: "indexing" }} />);
  expect(screen.getByText("Indexing…")).toBeTruthy();
  expect(screen.getByLabelText("Usage unavailable")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /0 tokens/ })).toBeNull();
});

test("state changes retain the chart frame, controls, and footer", async () => {
  const current = await usageProps();
  const view = render(<UsageOverview {...current} />);
  const plot = view.container.querySelector(".usage-plot");
  const footer = view.container.querySelector(".usage-footer");
  const periodControl = screen.getByRole("button", { name: "Select Usage period" });
  for (const props of [
    { ...current, usage: unavailable, history: null },
    { ...current, usage: { ...unavailable, scanStatus: "indexing" as const }, history: null },
    { ...current, history: null },
    current,
  ]) {
    view.rerender(<UsageOverview {...props} />);
    expect(view.container.querySelector(".usage-plot")).toBe(plot);
    expect(view.container.querySelector(".usage-footer")).toBe(footer);
    expect(screen.getByRole("button", { name: "Select Usage period" })).toBe(periodControl);
  }
});

test("refresh keeps focused detail and day rollover removes the old detail", async () => {
  const current = await usageProps();
  const view = render(<UsageOverview {...current} />);
  const column = view.container.querySelector(".usage-column:last-of-type")!;
  fireEvent.focus(column);
  const tooltip = screen.getByRole("tooltip");
  view.rerender(<UsageOverview {...structuredClone(current)} />);
  expect(screen.getByRole("tooltip")).toBe(tooltip);
  expect(view.container.querySelector(".usage-column:last-of-type")).toBe(column);
  view.rerender(<UsageOverview {...await usageProps("2026-09-12T00:15:00Z")} />);
  expect(screen.queryByRole("tooltip")).toBeNull();
  expect(view.container.querySelectorAll(".usage-column")).toHaveLength(1);
});

type Breakdown = Extract<ComputerUsageView, { status: "ready" }>;

const usageRows = (observedTokens: number) =>
  (["codex", "claude", "combined"] as const).flatMap((scope) =>
    ([1, 7, 30] as const).map((windowDays) => ({
      observedTokens: observedTokens * windowDays,
      scope,
      windowDays,
    })),
  );

// The local records in the preview have 14.8M tokens for today.
function computerUsage(total: number, computers: readonly [current: number, other: number]) {
  const view: Breakdown = {
    computers: [
      { current: true, generation: 1, platform: "macos", usage: usageRows(computers[0]) },
      { current: false, generation: 2, platform: "linux", usage: usageRows(computers[1]) },
    ],
    contractVersion: 1,
    status: "ready",
    total: usageRows(total).map(({ scope, windowDays, observedTokens }) => ({
      scope,
      windowDays,
      observedTokens,
      apiEquivalentCostUsd: windowDays * 10,
    })),
  };
  return view;
}
const computerRows = () =>
  within(screen.getByRole("list", { name: "Usage by computer" }))
    .getAllByRole("listitem")
    .map((row) =>
      Array.from(row.children, (field) => field.textContent)
        .filter(Boolean)
        .join(" "),
    );

test("shows the Profile total, each computer, and a chart that stays local", async () => {
  const view = render(
    <UsageOverview
      {...await usageProps()}
      computerUsage={computerUsage(59_200_000, [14_800_000, 44_400_000])}
    />,
  );
  expect(screen.getByLabelText("59,200,000 tokens")).toBeTruthy();
  expect(screen.getByText("≈ $10.00 API equivalent · 2 computers")).toBeTruthy();
  expect(computerRows()).toEqual(["Linux 2 44.4M 75%", "Mac 1 (This computer) 14.8M 25%"]);
  expect(view.container.querySelector(".usage-local")?.textContent).toBe(
    "This computer by hour14.8M",
  );
  expect(view.container.querySelectorAll(".usage-column")).toHaveLength(17);
  expect(screen.queryByText("The total counts shared work once.")).toBeNull();
  await select("period", "30 days");
  expect(screen.getByLabelText("1,776,000,000 tokens")).toBeTruthy();
  expect(view.container.querySelector(".usage-local")?.textContent).toContain(
    "This computer by day",
  );
});

test("explains shared work and usage without a connected computer", async () => {
  const props = await usageProps();
  const view = render(
    <UsageOverview
      {...props}
      computerUsage={computerUsage(20_000_000, [14_800_000, 14_800_000])}
    />,
  );
  expect(screen.getByLabelText("20,000,000 tokens")).toBeTruthy();
  expect(screen.getByText("The total counts shared work once.")).toBeTruthy();
  expect(computerRows()).toEqual(["Mac 1 (This computer) 14.8M", "Linux 2 14.8M"]);
  expect(view.container.querySelector(".usage-share")).toBeNull();
  view.rerender(
    <UsageOverview {...props} computerUsage={computerUsage(29_600_000, [14_800_000, 7_400_000])} />,
  );
  expect(computerRows()).toEqual([
    "Mac 1 (This computer) 14.8M 50%",
    "Linux 2 7.4M 25%",
    "Other usage 7.4M 25%",
  ]);
  expect(screen.queryByText("The total counts shared work once.")).toBeNull();
});

test("keeps the leaderboard total and uploaded rows when local records are ahead", async () => {
  const view = render(
    <UsageOverview
      {...await usageProps()}
      computerUsage={computerUsage(12_000_000, [9_000_000, 3_000_000])}
    />,
  );
  expect(screen.getByLabelText("12,000,000 tokens")).toBeTruthy();
  expect(screen.getByText("≈ $10.00 API equivalent · 2 computers")).toBeTruthy();
  expect(computerRows()).toEqual(["Mac 1 (This computer) 9M 75%", "Linux 2 3M 25%"]);
  expect(
    screen.getByText("The rows show synced usage. The chart uses local records."),
  ).toBeTruthy();
  expect(view.container.querySelector(".usage-local")?.textContent).toBe(
    "This computer by hour14.8M",
  );
});

test("distinguishes a missing upload from a confirmed zero", () => {
  const data = computerUsage(200, [200, 0]);
  const missing = data.computers.map((computer) => ({
    ...computer,
    usage: computer.usage.map((row) => ({ ...row, observedTokens: null })),
  }));
  const view = render(
    <UsageOverview
      usage={unavailable}
      computerUsage={{ ...data, computers: [data.computers[0]!, missing[1]!] }}
    />,
  );
  expect(computerRows()).toEqual(["Mac 1 (This computer) 200 100%", "Linux 2 —"]);
  view.rerender(<UsageOverview usage={unavailable} computerUsage={data} />);
  expect(computerRows()).toEqual(["Mac 1 (This computer) 200 100%", "Linux 2 0 0%"]);

  const zero = computerUsage(0, [0, 0]);
  view.rerender(
    <UsageOverview usage={unavailable} computerUsage={{ ...zero, computers: missing }} />,
  );
  expect(screen.getByLabelText("Usage unavailable")).toBeTruthy();
  expect(computerRows()).toEqual(["Mac 1 (This computer) —", "Linux 2 —"]);
  view.rerender(<UsageOverview usage={unavailable} computerUsage={zero} />);
  expect(screen.getByLabelText("0 tokens")).toBeTruthy();
  expect(computerRows()).toEqual(["Mac 1 (This computer) 0", "Linux 2 0"]);
  expect(view.container.querySelector(".usage-share")).toBeNull();
});

test("keeps small contributions and flags even a small overlap", () => {
  const view = render(
    <UsageOverview usage={unavailable} computerUsage={computerUsage(10_000, [9_979, 20])} />,
  );
  expect(computerRows()).toEqual([
    "Mac 1 (This computer) 10K 99.8%",
    "Linux 2 20 0.2%",
    "Other usage 1 <0.1%",
  ]);
  view.rerender(
    <UsageOverview usage={unavailable} computerUsage={computerUsage(10_000, [9_981, 20])} />,
  );
  expect(screen.getByText("The total counts shared work once.")).toBeTruthy();
  expect(view.container.querySelector(".usage-share")).toBeNull();
});

test.each([null, { contractVersion: 1, status: "unavailable" } as const])(
  "keeps the local section without a breakdown (%s)",
  async (view) => {
    const rendered = render(<UsageOverview {...await usageProps()} computerUsage={view} />);
    expect(screen.getByLabelText("14,800,000 tokens")).toBeTruthy();
    expect(screen.queryByRole("list", { name: "Usage by computer" })).toBeNull();
    expect(rendered.container.querySelector(".usage-local")).toBeNull();
  },
);
