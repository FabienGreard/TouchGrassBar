import type { ComputerUsageView, DoomerboardScopeV1 } from "@touchgrass/contracts";

import { computerName } from "#lib/computer-name";

type ComputerRow = {
  current: boolean;
  key: string;
  name: string;
  tokens: number | null;
  tone: string;
};

type ComputerUsage = {
  computers: number;
  costUsd: number | null;
  observedTokens: number | null;
  rows: ComputerRow[];
  sharedWork: boolean;
};

const toneCount = 4;

function selectComputerUsage(
  view: ComputerUsageView | null | undefined,
  scope: DoomerboardScopeV1,
  windowDays: number,
): ComputerUsage | null {
  if (view?.status !== "ready") return null;
  const selected = <Row extends { scope: DoomerboardScopeV1; windowDays: number }>(
    rows: readonly Row[],
  ) => rows.find((row) => row.scope === scope && row.windowDays === windowDays);
  const total = selected(view.total);
  if (!total) return null;
  // Keep the Profile and the rows on one server snapshot. Local history can
  // include records from before pairing that will never be uploaded.
  const rows = view.computers.map((computer, index): ComputerRow => ({
    current: computer.current,
    key: String(computer.generation),
    name: computerName(computer),
    tokens: selected(computer.usage)?.observedTokens ?? null,
    tone: String(index % toneCount),
  }));
  const uploaded = rows.reduce((sum, row) => sum + (row.tokens ?? 0), 0);
  const other = total.observedTokens - uploaded;
  if (other > 0) {
    rows.push({ current: false, key: "other", name: "Other usage", tokens: other, tone: "other" });
  }
  const missing = total.observedTokens === 0 && rows.every((row) => row.tokens === null);
  return {
    computers: view.computers.length,
    costUsd: missing ? null : (total.apiEquivalentCostUsd ?? null),
    observedTokens: missing ? null : total.observedTokens,
    rows: rows.sort((left, right) => (right.tokens ?? -1) - (left.tokens ?? -1)),
    sharedWork: uploaded > total.observedTokens,
  };
}

function shareLabel(tokens: number, total: number) {
  const percent = (tokens / total) * 100;
  if (tokens > 0 && percent < 0.1) return "<0.1%";
  if (tokens < total && percent > 99.9) return ">99.9%";
  if ((percent > 0 && percent < 1) || (percent > 99 && percent < 100)) {
    return `${Number(percent.toFixed(1))}%`;
  }
  return `${Math.round(percent)}%`;
}

function ComputerBreakdown({
  formatTokens,
  localTokens,
  usage,
}: {
  formatTokens: (tokens: number) => string;
  localTokens: number | null;
  usage: ComputerUsage;
}) {
  const total = usage.sharedWork ? null : usage.observedTokens;
  const showShares = total !== null && total > 0;
  const current = usage.rows.find((row) => row.current);
  return (
    <div className="usage-computers">
      {showShares && (
        <div aria-hidden="true" className="usage-share">
          {usage.rows.map((row) =>
            row.tokens !== null && row.tokens > 0 ? (
              <span data-tone={row.tone} key={row.key} style={{ flexGrow: row.tokens }} />
            ) : null,
          )}
        </div>
      )}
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
            {row.tokens === null ? (
              <b aria-label="No upload for this period" title="No upload for this period">
                —
              </b>
            ) : (
              <>
                <b>{formatTokens(row.tokens)}</b>
                {showShares && <em>{shareLabel(row.tokens, total)}</em>}
              </>
            )}
          </li>
        ))}
      </ul>
      {usage.sharedWork ? <p>The total counts shared work once.</p> : null}
      {localTokens !== null && current?.tokens !== localTokens && (
        <p>The rows show synced usage. The chart uses local records.</p>
      )}
    </div>
  );
}

export { ComputerBreakdown, selectComputerUsage };
