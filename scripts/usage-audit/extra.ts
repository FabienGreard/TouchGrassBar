import { chmodSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { homedir } from "node:os";
import type { Provider } from "./reference";

type Command = [string, ...string[]];
type Run = (
  args: Command,
  offline?: boolean,
  extra?: Record<string, string>,
) => { out: string; err: string };
type Options = { codexbar?: boolean; ccstats?: boolean };

function metric(value: unknown) {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0)
    throw new Error("Missing usage metric");
  return value;
}

// CodexBar can use the Mac calendar even with TZ=UTC. Keep its local period
// separate from the UTC day and model comparisons. Never return project data.
export function codexBarTotal(provider: Provider, json: string) {
  const rows = JSON.parse(json);
  const row = rows[0];
  if (
    !Array.isArray(rows) ||
    rows.length !== 1 ||
    row.provider !== provider ||
    row.source !== "local" ||
    row.reportingPeriod !== "rolling:30" ||
    row.currencyCode !== "USD" ||
    typeof row.historyCoverageIsEstablished !== "boolean"
  )
    throw new Error("Unexpected CodexBar result");
  const tokens = metric(row.last30DaysTokens);
  const unpriced = metric(row.coverage.unpriced);
  return {
    calendar: "Mac local",
    tokens,
    usd:
      unpriced || !tokens || row.last30DaysCostUSD == null ? null : metric(row.last30DaysCostUSD),
    history: row.historyCoverageIsEstablished ? "established" : "incomplete",
  };
}

export function ccstatsTotal(json: string, since: string, until: string) {
  const rows = JSON.parse(json);
  if (!Array.isArray(rows)) throw new Error("Unexpected ccstats result");
  const seen = new Set<string>();
  let tokens = 0,
    cost = 0,
    priced = true;
  for (const row of rows) {
    if (
      typeof row.date !== "string" ||
      !/^\d{4}-\d{2}-\d{2}$/.test(row.date) ||
      row.date < since ||
      row.date > until ||
      seen.has(row.date)
    )
      throw new Error("Unexpected ccstats day");
    seen.add(row.date);
    tokens += metric(row.total_tokens);
    if (row.cost == null || row.pricing_source === "unknown") priced = false;
    else cost += metric(row.cost);
  }
  return { calendar: "UTC", tokens, usd: tokens && priced ? cost : null, history: "unverified" };
}

const ccstatsVersion = "0.12.0";
const archiveSha256 = "71bc8b6d10091920a100bbcf49e524b54353ebcab6fdee4e9f645489e6c06409";

async function download(url: string) {
  const response = await fetch(url, { signal: AbortSignal.timeout(60000) });
  if (!response.ok) throw new Error("Public download failed");
  return new Uint8Array(await response.arrayBuffer());
}

// Only prepare tools in an empty, disposable home, before taking the snapshot.
export async function prepareExtra(options: Options, base: string, home: string, run: Run) {
  const versions: Record<string, string> = {};
  const bar = options.codexbar ? Bun.which("codexbar") : null;
  const args = [
    "cost",
    "--provider-native-only",
    "--json",
    "--no-color",
    "--refresh",
    "--days",
    "30",
  ];
  if (options.codexbar && !bar) throw new Error("Missing CodexBar CLI");
  if (bar) {
    const version = /^CodexBar (\d+\.\d+\.\d+)/.exec(run([bar, "--version"]).out);
    if (!version) throw new Error("Invalid CodexBar version");
    versions.codexbar = version[1]!;
    // Swift resolves the app's cache independently of HOME.
    for (const dir of [".codex/sessions", ".claude/projects"])
      mkdirSync(join(home, dir), { recursive: true });
    const profile =
      "(version 1)(allow default)(deny file-read* file-write* (subpath " +
      JSON.stringify(homedir()) +
      "))";
    run(["/usr/bin/sandbox-exec", "-p", profile, bar, ...args, "--provider", "claude"], false, {
      CODEX_HOME: join(home, ".codex"),
      CLAUDE_CONFIG_DIR: join(home, ".claude"),
    });
  }
  const stats = join(base, "ccstats");
  if (options.ccstats) {
    if (process.arch !== "arm64") throw new Error("ccstats requires Apple silicon");
    const archive = await download(
      "https://github.com/majiayu000/ccstats/releases/download/v" +
        ccstatsVersion +
        "/ccstats-aarch64-apple-darwin.tar.gz",
    );
    if (new Bun.CryptoHasher("sha256").update(archive).digest("hex") !== archiveSha256)
      throw new Error("Invalid ccstats archive");
    writeFileSync(join(base, "ccstats.tar.gz"), archive);
    run(["/usr/bin/tar", "-xzf", "ccstats.tar.gz", "ccstats"]);
    chmodSync(stats, 0o700);
    versions.ccstats = ccstatsVersion;
    const cache = join(home, ".cache/ccstats");
    mkdirSync(cache, { recursive: true });
    const prices = await download(
      "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json",
    );
    writeFileSync(join(cache, "pricing.json"), prices);
  }
  function compare(
    provider: Provider,
    settings: Record<string, string>,
    since: string,
    until: string,
  ) {
    const totals: Record<string, ReturnType<typeof codexBarTotal>> = {};
    if (options.ccstats) {
      const result = run(
        [
          stats,
          "daily",
          "--source",
          provider,
          "--json",
          "--no-cache",
          "--offline",
          "--strict-pricing",
          "--breakdown",
          "--since",
          since,
          "--until",
          until,
        ],
        true,
        settings,
      );
      totals.ccstats = ccstatsTotal(result.out, since, until);
    }
    if (bar) {
      // A single CLI call can cover only part of a large home. A stable
      // incomplete total stays explicitly incomplete in the report.
      let stable = 0;
      for (let pass = 0; pass < 100; pass++) {
        const row = codexBarTotal(
          provider,
          run([bar, ...args, "--provider", provider], true, settings).out,
        );
        stable = totals.codexbar?.tokens === row.tokens ? stable + 1 : 0;
        totals.codexbar = row;
        if (row.history === "established" || stable >= 3) break;
      }
    }
    return totals;
  }
  return { versions, compare };
}
