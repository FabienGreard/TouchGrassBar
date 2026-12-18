#!/usr/bin/env bun
import {
  constants,
  copyFileSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { homedir, tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { prepareExtra } from "./extra";
import { add, catalogs, holdout, Reference, type Provider } from "./reference";
import {
  ccReport,
  comparisons,
  dateBefore,
  empty,
  nativeReport,
  reconcile,
  tsReport,
} from "./report";

const native = resolve(import.meta.dir, "../../apps/desktop/src-tauri");
const versions = { ccusage: "20.1.3", tokscale: "4.26.1" };
const sandbox = ["/usr/bin/sandbox-exec", "-p", "(version 1)(allow default)(deny network*)"];
const utcToday = () => new Date().toISOString().slice(0, 10);
class AuditError extends Error {}

function snapshot(source: string, target: string, since: string, provider: Provider) {
  const files: string[] = [];
  if (existsSync(source) && lstatSync(source).isSymbolicLink())
    throw new AuditError("Use a local home with regular provider folders.");
  function walk(dir: string) {
    const path = join(source, dir);
    if (!existsSync(path) || !lstatSync(path).isDirectory()) return;
    for (const entry of readdirSync(path, { withFileTypes: true })) {
      const relative = join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(relative);
        continue;
      }
      if (
        !entry.isFile() ||
        !(
          entry.name.endsWith(".jsonl") ||
          (provider === "codex" && entry.name.endsWith(".jsonl.zst"))
        )
      )
        continue;
      const from = join(source, relative);
      const stat = lstatSync(from);
      if (!stat.isFile() || stat.mtimeMs < Date.parse(since)) continue;
      const to = join(target, relative);
      mkdirSync(dirname(to), { recursive: true });
      copyFileSync(from, to, constants.COPYFILE_FICLONE_FORCE);
      utimesSync(to, stat.atime, stat.mtime);
      files.push(to);
    }
  }
  for (const dir of provider === "claude" ? ["projects"] : ["sessions", "archived_sessions"])
    walk(dir);
  return files;
}

// Bound memory for large tool outputs. Only the parser sees the records.
async function readFile(file: string, ref: Reference) {
  const proc = file.endsWith(".zst")
    ? Bun.spawn([...sandbox, "zstd", "-qdc", file], {
        stdout: "pipe",
        stderr: "ignore",
        env: { PATH: process.env.PATH },
      })
    : null;
  const stream = proc ? proc.stdout : Bun.file(file).stream();
  const reader = ref.reader();
  let pending: Buffer[] = [];
  let length = 0;
  let skipped = 0;
  for await (const bytes of stream) {
    const chunk = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    let start = 0;
    while (start < chunk.length) {
      const end = chunk.indexOf(10, start);
      const part = chunk.subarray(start, end === -1 ? chunk.length : end);
      length += part.length;
      if (length <= 4 * 1024 * 1024) pending.push(part);
      if (end === -1) break;
      if (length > 4 * 1024 * 1024) skipped++;
      else if (length) {
        const line = pending.length === 1 ? pending[0]! : Buffer.concat(pending);
        try {
          reader.observe(JSON.parse(line.toString()));
        } catch {
          ref.rejected++;
        }
      }
      pending = [];
      length = 0;
      start = end + 1;
    }
  }
  if (proc && (await proc.exited) !== 0) throw new AuditError("Cannot decode a Zstandard archive.");
  reader.finish();
  return { skipped, tail: length > 0 ? 1 : 0 };
}

async function audit(base: string, source: string) {
  const home = join(base, "home");
  const bin = join(base, "node_modules/.bin");
  mkdirSync(join(home, "probe"), { recursive: true });
  const env = {
    HOME: home,
    CFFIXED_USER_HOME: home,
    PATH: process.env.PATH,
    TZ: "UTC",
    NO_COLOR: "1",
    DO_NOT_TRACK: "1",
    XDG_CACHE_HOME: join(home, ".cache"),
  };
  function run(args: [string, ...string[]], offline = true, extra: Record<string, string> = {}) {
    const result = Bun.spawnSync([...(offline ? sandbox : []), ...args], {
      cwd: base,
      env: { ...env, ...extra },
      stdout: "pipe",
      stderr: "pipe",
    });
    if (result.exitCode !== 0)
      throw new AuditError(
        "Cannot run " +
          args[0].split("/").pop() +
          ". Check the tool installation and the last stage.",
      );
    return { out: result.stdout.toString(), err: result.stderr.toString() };
  }
  // No transcripts exist in the disposable home during network access.
  console.error("Preparing pinned tools and public prices…");
  writeFileSync(join(base, "package.json"), '{"private":true}');
  run(
    [
      process.execPath,
      "add",
      "--exact",
      "--ignore-scripts",
      ...Object.entries(versions).map(([k, v]) => k + "@" + v),
    ],
    false,
  );
  const refresh = JSON.parse(
    run([join(bin, "tokscale"), "pricing", "refresh", "--no-spinner", "--json"], false).out,
  );
  if (!refresh.sources.some((s: { models: number }) => s.models > 0))
    throw new AuditError("Tokscale could not download a public price list.");
  const cache = join(home, ".config/tokscale/cache");
  const tokscalePrices = Object.fromEntries(
    ["litellm", "models-dev", "openrouter"].map((key) => {
      const path = join(cache, "pricing-" + key + ".json");
      return [
        key,
        existsSync(path)
          ? new Bun.CryptoHasher("sha256").update(readFileSync(path)).digest("hex")
          : null,
      ];
    }),
  );
  const extra = await prepareExtra(values, base, home, run);
  console.error("Taking a local snapshot…");
  const date = utcToday();
  const since = dateBefore(date, 29);
  const capturedAt = new Date().toISOString();
  const paths = { claude: join(home, ".claude"), codex: join(home, ".codex") };
  const providers = ["claude", "codex"] as const;
  const samples = new Map(
    providers.map((p) => [p, snapshot(join(source, "." + p), paths[p], dateBefore(date, 59), p)]),
  );
  const results: Record<string, unknown> = {};
  let reviewRequired = false;
  for (const p of providers) {
    const files = samples.get(p)!;
    if (!files.length) {
      results[p] = null;
      continue;
    }
    console.error(p + ": indexing " + files.length + " files in a temporary database…");
    const settings = {
      CODEX_HOME: paths.codex,
      CLAUDE_CONFIG_DIR: paths.claude,
      TOUCHGRASS_USAGE_DEBUG_DATABASE: join(base, "codex.db"),
      TOUCHGRASS_CLAUDE_USAGE_DEBUG_DATABASE: join(base, "claude.db"),
      TOUCHGRASS_CLAUDE_USAGE_CONFIG_ROOT: paths.claude,
      TOUCHGRASS_CLAUDE_USAGE_PROBE_DIRECTORY: join(home, "probe"),
    };
    const nativePass = () =>
      run([join(native, "target/debug/debug_" + p + "_usage")], true, settings).err;
    let report = nativePass();
    for (let i = 1; i < 200 && report.includes(" scan=Indexing "); i++) {
      if (i % 20 === 0) console.error(p + ": still indexing after " + i + " passes…");
      report = nativePass();
    }
    const app = nativeReport(p, report);
    if (
      JSON.stringify([...app.periods]) !==
      JSON.stringify([...nativeReport(p, nativePass()).periods])
    )
      throw new AuditError("The native totals changed during replay.");
    console.error(p + ": comparing offline reports…");
    const range = ["--offline", "--since", since, "--until", date];
    const ccusage = ccReport(
      p,
      run(
        [
          join(bin, "ccusage"),
          p,
          "daily",
          "--json",
          "--timezone",
          "UTC",
          ...range,
          ...(p === "claude" ? ["--mode", "calculate", "--breakdown"] : ["--speed", "standard"]),
        ],
        true,
        settings,
      ).out,
    );
    const tokscale = tsReport(
      p,
      run(
        [join(bin, "tokscale"), "graph", "-c", p, "--home", home, "--no-spinner", ...range],
        true,
        settings,
      ).out,
    );
    console.error(p + ": checking individual requests…");
    const check = new Reference(p, since, date);
    let skipped = 0,
      tails = 0;
    for (const file of files) {
      const status = await readFile(file, check);
      skipped += status.skipped;
      tails += status.tail;
    }
    const reference = empty();
    reference.models = check.ledger();
    for (const [key, value] of reference.models) add(reference.daily, key.slice(0, 10), value);
    const { requests, rejected, conflicts, copies, legacyOnlyFiles } = check;
    if (values.codexbar || values.ccstats) console.error(p + ": checking additional local tools…");
    const additional30Days = extra.compare(p, settings, since, date);
    const agreement = reconcile(app, reference);
    if (
      !requests ||
      rejected ||
      conflicts ||
      legacyOnlyFiles ||
      skipped ||
      tails ||
      agreement.tokenDifferences ||
      agreement.priceDifferences ||
      agreement.incompletePrices
    ) {
      reviewRequired = true;
    }
    results[p] = {
      additional30Days,
      files: files.length,
      archives: files.filter((f) => f.endsWith(".zst")).length,
      agreement,
      referenceChecks: {
        requests,
        rejected,
        conflicts,
        copies,
        legacyOnlyFiles,
        oversizedLines: skipped,
        partialTails: tails,
      },
      holdout: holdout(reference.models),
      ...comparisons(date, p, { app, reference, ccusage, tokscale }),
    };
  }
  if (date !== utcToday()) throw new AuditError("The UTC date changed. Run the audit again.");
  if (!results.claude && !results.codex)
    throw new AuditError("No recent session files in this home.");
  return {
    capturedAt,
    since,
    until: date,
    versions: { ...versions, ...extra.versions },
    catalogs,
    tokscalePrices,
    reviewRequired,
    results,
  };
}

const { values } = parseArgs({
  options: {
    home: { type: "string" },
    json: { type: "boolean" },
    check: { type: "boolean" },
    codexbar: { type: "boolean" },
    ccstats: { type: "boolean" },
  },
});
if (values.codexbar && !Bun.which("codexbar")) throw new Error("Install the CodexBar CLI first.");
if (values.ccstats && process.arch !== "arm64")
  throw new Error("The pinned ccstats build needs Apple silicon.");
if (process.platform !== "darwin" || !Bun.which("zstd") || !Bun.which("node"))
  throw new Error("Use macOS with Node.js and zstd installed.");
const built = Bun.spawnSync(
  ["cargo", "build", "--locked", "--bin", "debug_codex_usage", "--bin", "debug_claude_usage"],
  { cwd: native, stderr: "inherit" },
);
if (built.exitCode !== 0) throw new Error("Build failed");
const base = mkdtempSync(join(tmpdir(), "usage-audit-"));
function cleanup() {
  rmSync(base, { recursive: true, force: true });
}
for (const signal of ["SIGINT", "SIGTERM"] as const) {
  process.once(signal, () => {
    cleanup();
    process.exit(1);
  });
}
try {
  const report = await audit(base, resolve(values.home ?? homedir()));
  if (values.json) console.log(JSON.stringify(report, null, 2));
  else {
    console.log("UTC snapshot", report.capturedAt, report.versions);
    for (const [p, data] of Object.entries(report.results)) {
      if (!data) {
        console.log(p, "No local data");
        continue;
      }
      console.log(p);
      const result = data as {
        periods: Record<string, unknown>[];
        additional30Days: Record<string, unknown>;
        agreement: unknown;
        referenceChecks: unknown;
        holdout: unknown;
      };
      for (const row of result.periods) {
        const { period, ...sources } = row;
        console.log(period);
        console.table(sources);
      }
      if (Object.keys(result.additional30Days).length) {
        console.log("Additional 30-day reports");
        console.table(result.additional30Days);
      }
      console.log("App vs reference", result.agreement);
      console.log("Reference checks", result.referenceChecks, "Hidden price test", result.holdout);
    }
    if (report.reviewRequired)
      console.log("Check the differences and price coverage in the JSON report.");
  }
  if (values.check && report.reviewRequired) process.exitCode = 2;
} catch (error) {
  // Do not print parser exceptions, subprocess output or source paths.
  console.error(
    error instanceof AuditError
      ? error.message
      : "Usage comparison failed. Check the last stage, tool versions, data and UTC date.",
  );
  process.exitCode = 1;
} finally {
  cleanup();
}
