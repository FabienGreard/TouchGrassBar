import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

import { describe, expect, test } from "vitest";

const jobs = JSON.parse(
  execFileSync(
    "bun",
    [
      "-e",
      'console.log(JSON.stringify(Bun.YAML.parse(await Bun.file(".github/workflows/ci.yml").text()).jobs))',
    ],
    { encoding: "utf8" },
  ),
);

describe("native CI", () => {
  test("skips macOS only for changes to landing page source and assets", () => {
    const cwd = mkdtempSync(join(tmpdir(), "touchgrass-ci-"));
    const git = (...args: string[]) => execFileSync("git", args, { cwd, encoding: "utf8" }).trim();
    const add = (path: string) => {
      mkdirSync(dirname(join(cwd, path)), { recursive: true });
      writeFileSync(join(cwd, path), "test");
      git("add", path);
      return git("write-tree");
    };
    const scope = (base: string, head: string) => {
      const output = join(cwd, "output");
      writeFileSync(output, "");
      const step = jobs.scope.steps.find((item: { id?: string }) => item.id === "changes");
      execFileSync("bash", ["-e", "-c", step.run], {
        cwd,
        env: { ...process.env, BASE_SHA: base, GITHUB_SHA: head, GITHUB_OUTPUT: output },
        stdio: "pipe",
      });
      return readFileSync(output, "utf8").trim();
    };

    try {
      git("init", "--quiet");
      const base = git("write-tree");
      add("apps/landing/public/llms.txt");
      const landing = add("apps/landing/src/components/LandingPage.astro");
      expect(scope(base, landing)).toBe("landing_only=true");
      expect(scope(landing, base)).toBe("landing_only=true");
      expect(scope(base, base)).toBe("landing_only=false");
      expect(scope("0".repeat(40), landing)).toBe("landing_only=false");
      const mixed = add("apps/desktop/src/main.ts");
      expect(scope(base, mixed)).toBe("landing_only=false");
      git("mv", "apps/desktop/src/main.ts", "apps/landing/src/main.ts");
      const renamed = git("write-tree");
      expect(scope(mixed, renamed)).toBe("landing_only=false");
      expect(scope(renamed, add("bun.lock"))).toBe("landing_only=false");
    } finally {
      rmSync(cwd, { force: true, recursive: true });
    }
  });

  test("accepts only a planned skip or a successful required native job", () => {
    const check = (landing: string, native: string, quality = "success", scope = "success") =>
      spawnSync("bash", ["-e", "-c", jobs.required.steps[0].run], {
        encoding: "utf8",
        env: {
          ...process.env,
          LANDING_ONLY: landing,
          NATIVE_RESULT: native,
          QUALITY_RESULT: quality,
          SCOPE_RESULT: scope,
        },
      });
    expect(check("true", "skipped").status).toBe(0);
    expect(check("true", "success").status).toBe(0);
    expect(check("false", "success").status).toBe(0);
    expect(check("false", "skipped").status).toBe(1);
    expect(check("true", "skipped", "failure").status).toBe(1);
    expect(check("true", "skipped", "success", "failure").status).toBe(1);
    expect(check("false", "abandoned").stdout).toContain("Retry Native app");
    for (const result of ["abandoned", "cancelled", "failure"]) {
      expect(check("true", result).status).toBe(1);
      expect(check("false", result).status).toBe(1);
    }
  });
});
