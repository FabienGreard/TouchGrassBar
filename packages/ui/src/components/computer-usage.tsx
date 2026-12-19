import type { ComputerUsageView, DoomerboardScopeV1, UsageTotal } from "@touchgrass/contracts";

import { computerName } from "#lib/computer-name";

type ComputerRow = {
  current: boolean;
  key: string;
  name: string;
  tokens: number;
  tone: string;
};

type ComputerUsage = {
  computers: number;
  costUsd: number | null;
  observedTokens: number;
  rows: ComputerRow[];
  sharedWork: boolean;
};

const noUsage = { apiEquivalentCostUsd: null, observedTokens: 0 };
const toneCount = 4;
// The server and the local records update at different times. Ignore a
// difference that the panel would round to zero percent.
const visibleShare = 0.005;

function selectComputerUsage(
  view: ComputerUsageView | null | undefined,
  scope: DoomerboardScopeV1,
  windowDays: number,
  local: UsageTotal,
): ComputerUsage | null {
  if (view?.status !== "ready") return null;
  const selected = <Row extends { scope: DoomerboardScopeV1; windowDays: number }>(
    rows: readonly Row[],
  ) => rows.find((row) => row.scope === scope && row.windowDays === windowDays);
  const total = selected(view.total);
  if (!total) return null;
  const known = local.availability === "unavailable" ? noUsage : local;
  const localTokens = known.observedTokens;

  let uploaded = 0;
  const rows = view.computers.map((computer, index): ComputerRow => {
    const tokens = selected(computer.usage)?.observedTokens ?? 0;
    uploaded += tokens;
    return {
      current: computer.current,
      key: String(computer.generation),
      name: computerName(computer),
      // This computer can have work that it has not uploaded yet.
      tokens: computer.current ? Math.max(tokens, localTokens) : tokens,
      tone: String(index % toneCount),
    };
  });
  // The total is a lower bound, so it cannot be less than the local records.
  const observedTokens = Math.max(localTokens, total.observedTokens);
  const { apiEquivalentCostUsd } = localTokens > total.observedTokens ? known : total;
  const other = observedTokens - rows.reduce((sum, row) => sum + row.tokens, 0);
  if (other > observedTokens * visibleShare) {
    rows.push({ current: false, key: "other", name: "Other usage", tokens: other, tone: "other" });
  }
  return {
    computers: view.computers.length,
    costUsd: apiEquivalentCostUsd ?? null,
    observedTokens,
    rows: rows.sort((left, right) => right.tokens - left.tokens),
    sharedWork: uploaded > total.observedTokens * (1 + visibleShare),
  };
}

function ComputerBreakdown({
  formatTokens,
  usage,
}: {
  formatTokens: (tokens: number) => string;
  usage: ComputerUsage;
}) {
  const reported = usage.rows.reduce((sum, row) => sum + row.tokens, 0);
  const percent = (tokens: number) => (reported === 0 ? 0 : (tokens / reported) * 100);
  return (
    <div className="usage-computers">
      <div aria-hidden="true" className="usage-share">
        {usage.rows.map((row) =>
          row.tokens > 0 ? (
            <span data-tone={row.tone} key={row.key} style={{ flexGrow: percent(row.tokens) }} />
          ) : null,
        )}
      </div>
      <ul aria-label="Usage by computer">
        {usage.rows.map((row) => (
          <li
            key={row.key}
            title={
              row.key === "other"
                ? "Usage from a forgotten computer, or usage that the server cannot assign to one computer."
                : undefined
            }
          >
            <i data-tone={row.tone} />
            <span>
              {row.name}
              {row.current ? <small> (This computer)</small> : null}
            </span>
            <b>{formatTokens(row.tokens)}</b>
            <em>{Math.round(percent(row.tokens))}%</em>
          </li>
        ))}
      </ul>
      {usage.sharedWork ? <p>The total counts shared work once.</p> : null}
    </div>
  );
}

export { ComputerBreakdown, selectComputerUsage };
