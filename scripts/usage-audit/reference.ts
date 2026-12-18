// Independent request arithmetic. The only shared input with the Rust index is
// the dated rate card. The separate audit:providers checks upstream prices.
import openai from "../../apps/desktop/src-tauri/pricing/openai-standard.json";
import anthropic from "../../apps/desktop/src-tauri/pricing/anthropic-standard.json";

export type Provider = "claude" | "codex";
export type Amount = { tokens: number; usd: number; priced: number };
export type Ledger = Map<string, Amount>;
export const catalogs = { claude: anthropic.basis, codex: openai.basis };

export function sum(rows: Iterable<Amount>): Amount {
  const result = { tokens: 0, priced: 0, usd: 0 };
  for (const row of rows) {
    result.tokens += row.tokens;
    result.priced += row.priced;
    result.usd += row.usd;
  }
  return result;
}

export function add(ledger: Ledger, key: string, value: Amount) {
  const previous = ledger.get(key);
  ledger.set(key, previous ? sum([previous, value]) : value);
}

function modelFor<T extends { name: string; aliases: string[] }>(models: T[], name: string) {
  return models.find((m) => m.name === name || m.aliases.includes(name));
}

// Only catalog names can appear in reports. Never echo log-supplied strings.
export function modelName(provider: Provider, name: string) {
  const model =
    provider === "codex" ? modelFor(openai.models, name) : modelFor(anthropic.models, name);
  return model?.name ?? "unknown";
}

type Fields = Record<string, unknown>;
export function fields(value: unknown): Fields {
  return value && typeof value === "object" ? (value as Fields) : {};
}

function counter(value: unknown): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0)
    throw new Error("Invalid counter");
  return value;
}

function request(provider: Provider, day: string, model: string, u: Fields): Amount {
  const input = counter(u.input_tokens);
  const output = counter(u.output_tokens);
  const current = (rate: { effectiveFrom: string; effectiveUntil: string | null }) =>
    rate.effectiveFrom <= day && (!rate.effectiveUntil || day < rate.effectiveUntil);
  if (provider === "codex") {
    const cached = counter(u.cached_input_tokens);
    const writes = counter(u.cache_write_input_tokens ?? 0);
    const tokens = counter(u.total_tokens);
    if (
      tokens !== input + output ||
      cached + writes > input ||
      counter(u.reasoning_output_tokens ?? 0) > output
    ) {
      throw new Error("Inconsistent Codex counters");
    }
    const rate = modelFor(openai.models, model)?.periods.find(current);
    if (!rate || (writes && rate.cacheWriteUsdPerMillion === null))
      return { tokens, usd: 0, priced: 0 };
    const prompt =
      (input - cached - writes) * rate.inputUsdPerMillion +
      cached * rate.cachedInputUsdPerMillion +
      writes * (rate.cacheWriteUsdPerMillion ?? 0);
    const long = input > rate.longContext.inputTokensAbove;
    const usd =
      (prompt * (long ? rate.longContext.inputMultiplier : 1) +
        output * rate.outputUsdPerMillion * (long ? rate.longContext.outputMultiplier : 1)) /
      1e6;
    return { tokens, usd, priced: tokens };
  }

  const cached = counter(u.cache_read_input_tokens);
  const writes = counter(u.cache_creation_input_tokens);
  const split = fields(u.cache_creation);
  const short = counter(split.ephemeral_5m_input_tokens ?? 0);
  const hour = counter(split.ephemeral_1h_input_tokens ?? 0);
  const tokens = input + cached + writes + output;
  const rate = modelFor(anthropic.models, model)?.standardPeriods.find(current);
  // This control measures standard token prices. Never silently price a
  // modified request or guess a cache duration.
  if (
    !rate ||
    short + hour !== writes ||
    (u.speed && u.speed !== "standard") ||
    (u.service_tier && u.service_tier !== "standard") ||
    (u.inference_geo && u.inference_geo !== "global") ||
    Object.values(fields(u.server_tool_use)).some((v) => v !== 0)
  )
    return { tokens, usd: 0, priced: 0 };
  const long = "longPrompt" in rate ? rate.longPrompt : undefined;
  const rates = long && tokens - output > long.abovePromptTokens ? long : rate;
  const usd =
    (input * rates.inputUsdPerMillion +
      cached * rates.cacheReadUsdPerMillion +
      short * rates.cacheWrite5mUsdPerMillion +
      hour * rates.cacheWrite1hUsdPerMillion +
      output * rates.outputUsdPerMillion) /
    1e6;
  return { tokens, usd, priced: tokens };
}

// One instance per provider, one reader per file. Do not mix notifications
// with individual responses. Keep conflicting copies out of the reference.
export class Reference {
  private seen = new Map<string, { key: string; value: Amount } | null>();
  rejected = 0;
  conflicts = 0;
  copies = 0;
  legacyOnlyFiles = 0;
  constructor(
    readonly provider: Provider,
    readonly since: string,
    readonly until: string,
  ) {}

  get requests() {
    return this.seen.size - this.conflicts;
  }

  reader() {
    let owner: unknown;
    let activeModel: unknown;
    let hasResponse = false;
    let hasNotification = false;
    return {
      finish: () => {
        if (hasNotification && !hasResponse) this.legacyOnlyFiles++;
      },
      observe: (event: Fields) => {
        const payload = fields(event.payload);
        if (event.type === "session_meta") owner ??= payload.id;
        if (event.type === "turn_context") activeModel = payload.model;
        const codex = this.provider === "codex";
        if (codex && payload.type === "token_count" && payload.info) hasNotification = true;
        if (event.type !== (codex ? "token_usage_record" : "assistant")) return;
        const message = codex ? payload : fields(event.message);
        if (codex && owner && owner !== message.thread_id) return;
        if (codex) hasResponse = true;
        if (!codex && message.model === "<synthetic>") return;
        try {
          const day = new Date(String(event.timestamp)).toISOString().slice(0, 10);
          if (day < this.since || day > this.until) return;
          const id = codex ? payload.response_id : message.id;
          if (
            !id ||
            typeof id !== "string" ||
            (codex && !owner) ||
            (!codex && (typeof event.requestId !== "string" || !event.requestId))
          )
            throw new Error("Missing identity");
          const name = modelName(this.provider, String(message.model ?? activeModel));
          const value = request(this.provider, day, name, fields(message.usage));
          const identity = codex ? id : JSON.stringify([id, event.requestId]);
          const key = day + " " + name;
          const existing = this.seen.get(identity);
          if (existing === undefined) this.seen.set(identity, { key, value });
          else if (existing !== null) {
            if (
              existing.key === key &&
              existing.value.tokens === value.tokens &&
              existing.value.priced === value.priced &&
              existing.value.usd === value.usd
            )
              this.copies++;
            else {
              this.conflicts++;
              this.seen.set(identity, null);
            }
          }
        } catch {
          this.rejected++;
        }
      },
    };
  }

  ledger(): Ledger {
    const ledger: Ledger = new Map();
    for (const item of this.seen.values()) if (item) add(ledger, item.key, item.value);
    return ledger;
  }
}

// Remove each fully priced model-day in turn. Estimate it from the other
// rows using the same weighted average assumption as the local projection.
export function holdout(ledger: Ledger) {
  const rows = [...ledger.values()].filter((r) => r.tokens > 0 && r.tokens === r.priced);
  if (rows.length < 2) return null;
  const all = sum(rows);
  const errors = rows.map((r) =>
    Math.abs(r.usd - (r.tokens * (all.usd - r.usd)) / (all.tokens - r.tokens)),
  );
  return {
    modelDays: rows.length,
    worstUsd: Math.max(...errors),
    weightedAbsolutePercent: all.usd ? (100 * errors.reduce((a, b) => a + b, 0)) / all.usd : null,
  };
}
