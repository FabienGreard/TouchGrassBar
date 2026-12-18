import { describe, expect, test } from "vitest";
import { ccstatsTotal, codexBarTotal } from "./extra";
import { Reference, holdout, sum } from "./reference";
import {
  ccReport,
  comparisons,
  dateBefore,
  empty,
  nativeReport,
  reconcile,
  tsReport,
} from "./report";

const day = "2026-12-18";
describe("optional 30-day comparisons", () => {
  const sample = {
    provider: "codex",
    source: "local",
    currencyCode: "USD",
    reportingPeriod: "rolling:30",
    historyCoverageIsEstablished: false,
    last30DaysTokens: 100,
    last30DaysCostUSD: 0.1,
    coverage: { unpriced: 0 },
    projects: [{ path: "private" }],
  };
  test("keeps CodexBar incomplete and excludes project and session data", () => {
    expect(codexBarTotal("codex", JSON.stringify([sample]))).toEqual({
      calendar: "Mac local",
      tokens: 100,
      usd: 0.1,
      history: "incomplete",
    });
    expect(() => codexBarTotal("claude", JSON.stringify([sample]))).toThrow();
    expect(() =>
      codexBarTotal("codex", JSON.stringify([{ ...sample, reportingPeriod: "all" }])),
    ).toThrow();
  });

  test("does not display a partial CodexBar price as a total", () => {
    const json = JSON.stringify([{ ...sample, coverage: { unpriced: 4 } }]);
    expect(codexBarTotal("codex", json).usd).toBeNull();
  });

  test("adds the ccstats daily totals once and checks the requested dates", () => {
    const row = {
      date: day,
      total_tokens: 31,
      cost: 0.01,
      pricing_source: "cache",
      reasoning_tokens: 3,
    };
    const previous = { ...row, date: dateBefore(day, 1), total_tokens: 16 };
    const read = (rows: unknown[]) => ccstatsTotal(JSON.stringify(rows), previous.date, day);
    expect(read([row, previous])).toMatchObject({ tokens: 47, usd: 0.02 });
    expect(read([row, { ...previous, cost: null }]).usd).toBeNull();
    expect(() => read([row, row])).toThrow();
    expect(() => read([{ ...row, date: dateBefore(day, 31) }])).toThrow();
  });
});

const timestamp = "2026-12-19T00:15:00+01:00";
function codex(input: number, response = "r1", thread = "owner") {
  return {
    type: "token_usage_record",
    timestamp,
    payload: {
      response_id: response,
      thread_id: thread,
      usage: {
        input_tokens: input,
        cached_input_tokens: 100,
        cache_write_input_tokens: 20,
        output_tokens: 40,
        reasoning_output_tokens: 30,
        total_tokens: input + 40,
      },
    },
  };
}

function setupCodex() {
  const ref = new Reference("codex", day, day);
  const reader = ref.reader();
  reader.observe({ type: "session_meta", payload: { id: "owner" } });
  reader.observe({ type: "turn_context", payload: { model: "gpt-6.3-astra" } });
  return { ref, reader };
}

const assistant = {
  type: "assistant",
  timestamp,
  requestId: "request",
  message: {
    id: "message",
    model: "claude-opus-5-5",
    usage: {
      input_tokens: 10,
      output_tokens: 20,
      cache_read_input_tokens: 30,
      cache_creation_input_tokens: 40,
      cache_creation: { ephemeral_5m_input_tokens: 5, ephemeral_1h_input_tokens: 35 },
    },
  },
};

describe("independent local usage calculation", () => {
  test.each([
    [272000, 1, 1],
    [272001, 2, 1.5],
  ])("charges each Codex category once at %i input tokens", (input, promptFactor, outputFactor) => {
    const { ref, reader } = setupCodex();
    reader.observe(codex(input));
    reader.observe(codex(input));
    reader.observe(codex(input, "copy", "ancestor"));
    reader.observe({ type: "event_msg", payload: { type: "token_count", info: {} } });
    reader.finish();
    expect(ref.copies).toBe(1);
    expect(ref.legacyOnlyFiles).toBe(0);
    expect(ref.requests).toBe(1);
    const row = ref.ledger().get(day + " gpt-6.3-astra")!;
    expect(row.tokens).toBe(input + 40);
    expect(row.priced).toBe(row.tokens);
    expect(row.usd).toBeCloseTo(
      (((input - 120) * 8 + 100 * 0.4 + 20 * 10) * promptFactor + 40 * 40 * outputFactor) / 1e6,
      10,
    );
  });

  test("rejects inconsistent counters and removes conflicting copies", () => {
    const { ref, reader } = setupCodex();
    reader.observe(codex(100));
    reader.observe(codex(200));
    reader.observe(codex(201));
    reader.observe(codex(200));
    expect([ref.rejected, ref.conflicts, ref.requests]).toEqual([1, 1, 0]);
    expect(ref.ledger().size).toBe(0);
  });

  test("keeps a request with an unknown model unpriced and removes its label", () => {
    const { ref, reader } = setupCodex();
    const event = codex(200);
    reader.observe({ ...event, payload: { ...event.payload, model: "private-name" } });
    expect([...ref.ledger()]).toEqual([[day + " unknown", { tokens: 240, priced: 0, usd: 0 }]]);
  });

  test("counts Claude requests once across files and separates 5 minute and 1 hour writes", () => {
    const ref = new Reference("claude", day, day);
    ref.reader().observe(assistant);
    ref.reader().observe(assistant);
    ref.reader().observe({ ...assistant, requestId: "other" });
    ref.reader().observe({ ...assistant, requestId: "later", timestamp: "2026-12-19T00:00:00Z" });
    expect(ref.copies).toBe(1);
    const row = sum(ref.ledger().values());
    expect(row.tokens).toBe(200);
    expect(row.usd).toBeCloseTo((2 * (10 * 4 + 20 * 20 + 30 * 0.2 + 5 * 5 + 35 * 8)) / 1e6, 10);
  });

  test.each([
    [100000, 1],
    [100001, 5],
  ])("includes cached reads in the Haiku context boundary at %i", (input, factor) => {
    const ref = new Reference("claude", day, day);
    ref.reader().observe({
      ...assistant,
      toolUseResults: { toolu_syntheticGcpMarker: {} },
      message: {
        ...assistant.message,
        model: "claude-haiku-5-5",
        usage: { ...assistant.message.usage, cache_read_input_tokens: input - 50 },
      },
    });
    const row = sum(ref.ledger().values());
    expect(row.tokens).toBe(input + 20);
    expect(row.usd).toBeCloseTo(
      (factor * (10 * 0.1 + 20 * 0.5 + (input - 50) * 0.01 + 5 * 0.125 + 35 * 0.2)) / 1e6,
      10,
    );
  });

  test("does not assume a missing Claude cache duration", () => {
    const ref = new Reference("claude", day, day);
    ref.reader().observe({
      ...assistant,
      message: {
        ...assistant.message,
        usage: { ...assistant.message.usage, cache_creation: undefined },
      },
    });
    expect(sum(ref.ledger().values())).toEqual({ tokens: 100, priced: 0, usd: 0 });
  });

  test("hides each known price from the weighted average and excludes incomplete rows", () => {
    const ledger = new Map([
      ["one", { tokens: 100, priced: 100, usd: 1 }],
      ["two", { tokens: 200, priced: 200, usd: 4 }],
      ["partial", { tokens: 100, priced: 1, usd: 10 }],
    ]);
    expect(holdout(ledger)).toEqual({ modelDays: 2, worstUsd: 2, weightedAbsolutePercent: 60 });
    ledger.delete("one");
    expect(holdout(ledger)).toBeNull();
  });
});

describe("report normalization", () => {
  test("finds canceling errors and separates missing prices from wrong prices", () => {
    const app = empty();
    const reference = empty();
    for (const key of ["a", "b", "c", "d", "e"]) {
      app.models.set(key, { tokens: 100, priced: 100, usd: 3 });
    }
    reference.models.set("a", { tokens: 110, priced: 110, usd: 3 });
    reference.models.set("b", { tokens: 90, priced: 90, usd: 3 });
    reference.models.set("c", { tokens: 100, priced: 100, usd: 3.12 });
    reference.models.set("d", { tokens: 100, priced: 50, usd: 1 });
    reference.models.set("e", { tokens: 100, priced: 100, usd: 3.000001 });
    expect(reconcile(app, reference)).toEqual({
      modelDays: 5,
      tokenDifferences: 2,
      priceDifferences: 1,
      incompletePrices: 1,
    });
  });

  test("compares UTC periods and never reports a partial tool price as a saving", () => {
    const report = [
      "[codex-usage-report] scan=Complete error_files=0",
      "[codex-usage-report] period=today authoritative_tokens=20 priced_local_tokens=19 projected_cost_usd=1",
      "[codex-usage-report] day=" +
        day +
        " model=private-name observed_tokens=20 priced_tokens=19 local_cost_usd=0.95",
    ].join("\n");
    expect(() => nativeReport("codex", report.replace("Complete", "Indexing"))).toThrow();
    const app = nativeReport("codex", report);
    const model = {
      inputTokens: 1,
      outputTokens: 4,
      cacheReadTokens: 5,
      cacheCreationTokens: 0,
      reasoningOutputTokens: 3,
    };
    const daily = [day, dateBefore(day, 6), dateBefore(day, 7), dateBefore(day, 30)].map(
      (date) => ({
        date,
        totalTokens: 20,
        costUSD: 0.2,
        models: { "private-name": { ...model, missingPricing: true }, "gpt-6.3-astra": model },
      }),
    );
    const ccusage = ccReport("codex", JSON.stringify({ daily }));
    const output = comparisons(day, "codex", { app, ccusage });
    expect(output.periods[0]).toMatchObject({
      app: { price: "modeled", usd: 1 },
      ccusage: { tokens: 20, pricedTokens: 10, price: "partial", usd: 0.2, usdDelta: null },
    });
    expect(output.periods[1]).toMatchObject({ ccusage: { tokens: 40 } });
    expect(output.periods[2]).toMatchObject({ ccusage: { tokens: 60 } });
    expect(JSON.stringify(output)).not.toContain("private-name");
  });

  test("treats missing Tokscale prices as unavailable and rejects the wrong provider", () => {
    const json = JSON.stringify({
      contributions: [
        {
          date: day,
          totals: { tokens: 20, cost: 0 },
          clients: [
            {
              modelId: "gpt-6.3-astra",
              client: "codex",
              tokens: { input: 1, cacheRead: 10, output: 5, reasoning: 4 },
              cost: 0,
              costProvenance: { kind: "unknown" },
            },
          ],
        },
      ],
    });
    expect(() => tsReport("claude", json)).toThrow();
    const tokscale = tsReport("codex", json);
    const result = comparisons(day, "codex", { app: empty(), tokscale });
    expect(result.modelDays[0]).toMatchObject({
      tokscale: { tokens: 20, usd: null, price: "unavailable" },
    });
  });
});
