import { add, fields, modelName, sum, type Amount, type Ledger, type Provider } from "./reference";

export type Reading = { daily: Ledger; models: Ledger; periods: Ledger };
export function empty(): Reading {
  return { daily: new Map(), models: new Map(), periods: new Map() };
}

function numeric(value: unknown) {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0)
    throw new Error("Missing or invalid metric");
  return value;
}

function dayKey(day: unknown) {
  if (typeof day !== "string" || !/^\d{4}-\d{2}-\d{2}$/.test(day)) throw new Error("Invalid day");
  return day;
}

export function nativeReport(provider: Provider, report: string) {
  const reading = empty();
  const lines = report.split("\n").filter((l) => l.includes("[" + provider + "-usage-report]"));
  if (!lines.some((l) => l.includes(" scan=Complete "))) throw new Error("Native scan incomplete");
  for (const line of lines) {
    const row = Object.fromEntries([...line.matchAll(/(\w+)=([^ ]+)/g)].map((m) => [m[1], m[2]]));
    if (row.period && row.authoritative_tokens !== "unavailable") {
      const tokens = numeric(Number(row.authoritative_tokens));
      const priced = numeric(Number(row.priced_local_tokens));
      const usd =
        !priced && row.projected_cost_usd === "unavailable"
          ? 0
          : numeric(Number(row.projected_cost_usd));
      reading.periods.set(row.period, { tokens, priced, usd });
    }
    if (!row.day) continue;
    const value = {
      tokens: numeric(Number(row.observed_tokens)),
      usd:
        row.priced_tokens === "0" && row.local_cost_usd === "unavailable"
          ? 0
          : numeric(Number(row.local_cost_usd)),
      priced: numeric(Number(row.priced_tokens)),
    };
    const day = dayKey(row.day);
    add(reading.daily, day, value);
    add(reading.models, day + " " + modelName(provider, row.model), value);
  }
  return reading;
}

export function ccReport(provider: Provider, json: string) {
  const reading = empty();
  for (const row of JSON.parse(json).daily) {
    const day = dayKey(row.date);
    const tokens = numeric(row.totalTokens);
    let unpriced = 0;
    const models =
      provider === "codex"
        ? Object.entries(row.models)
        : row.modelBreakdowns.map((m: { modelName: string }) => [m.modelName, m]);
    for (const [name, detail] of models) {
      const m = fields(detail);
      const n = ["inputTokens", "outputTokens", "cacheCreationTokens", "cacheReadTokens"].reduce(
        (t, k) => t + numeric(m[k]),
        0,
      );
      if (m.missingPricing) unpriced += n;
      // The Codex JSON has a daily price but no per-model dollars.
      add(reading.models, day + " " + modelName(provider, name), {
        tokens: n,
        priced: m.missingPricing ? 0 : n,
        usd: provider === "codex" ? 0 : numeric(m.cost),
      });
    }
    add(reading.daily, day, {
      tokens,
      usd: numeric(row.totalCost ?? row.costUSD),
      priced: tokens - unpriced,
    });
  }
  return reading;
}

export function tsReport(provider: Provider, json: string) {
  const reading = empty();
  for (const row of JSON.parse(json).contributions) {
    const day = dayKey(row.date);
    let unpriced = 0;
    for (const entry of row.clients) {
      if (entry.client !== provider) throw new Error("Wrong provider");
      const tokens = Object.values(entry.tokens as Record<string, number>).reduce(
        (a, v) => a + numeric(v),
        0,
      );
      const priced =
        !entry.costProvenance?.kind || entry.costProvenance.kind === "unknown" ? 0 : tokens;
      unpriced += tokens - priced;
      add(reading.models, day + " " + modelName(provider, entry.modelId), {
        tokens,
        priced,
        usd: numeric(entry.cost),
      });
    }
    add(reading.daily, day, {
      tokens: numeric(row.totals.tokens),
      priced: row.totals.tokens - unpriced,
      usd: numeric(row.totals.cost),
    });
  }
  return reading;
}

export function dateBefore(today: string, days: number) {
  return new Date(Date.parse(today) - days * 86400000).toISOString().slice(0, 10);
}

function compare(
  value: Amount,
  app: Amount | undefined,
  view: "projection" | "period" | "detail" | "tokens",
) {
  if (value.priced < 0 || value.priced > value.tokens) throw new Error("Invalid price coverage");
  const delta = app ? value.tokens - app.tokens : null;
  const usd = view !== "tokens" && value.priced > 0 ? value.usd : null;
  const price =
    usd === null
      ? "unavailable"
      : value.priced === value.tokens
        ? "full"
        : view === "projection"
          ? "modeled"
          : "partial";
  // A partial subtotal is never comparable to a full period estimate.
  const usdDelta =
    usd !== null &&
    app?.priced &&
    price !== "partial" &&
    (view !== "detail" || app.priced === app.tokens)
      ? usd - app.usd
      : null;
  return {
    tokens: value.tokens,
    usd,
    price,
    pricedTokens: value.priced,
    tokenDelta: delta,
    tokenDeltaPercent: app?.tokens && delta !== null ? (100 * delta) / app.tokens : null,
    usdDelta,
    usdDeltaPercent: app?.usd && usdDelta !== null ? (100 * usdDelta) / app.usd : null,
  };
}

// Compare the finest shared grain so errors on different days cannot cancel.
export function reconcile(app: Reading, reference: Reading) {
  const keys = new Set([...app.models.keys(), ...reference.models.keys()]);
  let tokenDifferences = 0,
    priceDifferences = 0,
    incompletePrices = 0;
  for (const key of keys) {
    const a = app.models.get(key);
    const b = reference.models.get(key);
    if (!a || !b || a.tokens !== b.tokens) tokenDifferences++;
    else if (a.priced !== a.tokens || b.priced !== b.tokens) incompletePrices++;
    else if (Math.abs(a.usd - b.usd) >= 0.01) priceDifferences++;
  }
  return { modelDays: keys.size, tokenDifferences, priceDifferences, incompletePrices };
}

export function comparisons(
  today: string,
  provider: Provider,
  sources: Record<string, Reading> & { app: Reading },
) {
  const periods = [1, 7, 30].map((days) => {
    const period = days === 1 ? "today" : days + "-day";
    const app = sources.app.periods.get(period);
    const since = dateBefore(today, days - 1);
    const values = Object.entries(sources).map(([name, reading]) => {
      const rows = [...reading.daily]
        .filter(([d]) => d >= since && d <= today)
        .map(([, row]) => row);
      const amount = name === "app" ? app : rows.length ? sum(rows) : null;
      return [name, amount ? compare(amount, app, name === "app" ? "projection" : "period") : null];
    });
    return { period, ...Object.fromEntries(values) };
  });
  const breakdown = (field: "daily" | "models") => {
    const keys = new Set(Object.values(sources).flatMap((r) => [...r[field].keys()]));
    return [...keys]
      .filter((key) => key.slice(0, 10) >= dateBefore(today, 29) && key.slice(0, 10) <= today)
      .sort()
      .map((key) => {
        const app = sources.app[field].get(key);
        const values = Object.entries(sources).map(([name, r]) => {
          const entry = r[field].get(key);
          return [
            name,
            entry
              ? compare(
                  entry,
                  app,
                  name === "ccusage" && field === "models" && provider === "codex"
                    ? "tokens"
                    : "detail",
                )
              : null,
          ];
        });
        return { key, ...Object.fromEntries(values) };
      });
  };
  return { periods, daily: breakdown("daily"), modelDays: breakdown("models") };
}
