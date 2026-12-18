import { createUsageDemoHistory } from "@touchgrass/ui/lib/usage-demo";
import {
  Brand,
  Button,
  DesktopAppIcon,
  DoomerboardRankings,
  DoomerboardToolbar,
  EllipsisIcon,
  PanelShell,
  ProviderCard,
  ProviderMark,
  QuotaProgress,
  UsageOverview,
  type DoomerboardRow,
} from "@touchgrass/ui";
import type { ProviderPresentation, UsagePeriods } from "@touchgrass/contracts";
import { Fragment, type CSSProperties, type ReactNode } from "react";

import appleLogo from "../assets/providers/apple.svg?url";
import githubLogo from "../assets/providers/github.svg?url";
import xLogo from "../assets/providers/x.svg?url";
import { downloadFallbackUrl } from "../lib/download-resolver";
import { GARDEN_COPY, isGardenTime, type GardenTime } from "../lib/garden-time";

type LandingExperienceProps = {
  initialGardenTime?: GardenTime | undefined;
};

type ProductSpecimenProps = {
  children: ReactNode;
  className: string;
  designWidth: number;
};

type ProductSpecimenStyle = CSSProperties & {
  "--product-specimen-width": string;
};

const GLOBAL_ROWS: DoomerboardRow[] = [
  {
    apiEquivalentCost: "≈ $214.96",
    displayName: "laura",
    note: "ABSOLUTELY FINE",
    rank: 1,
    tokenScore: "18.2M",
    touchGrassId: "#TG-4COLD7",
  },
  {
    apiEquivalentCost: "≈ $151.84",
    displayName: "nora",
    note: "YOU",
    rank: 2,
    tokenScore: "12.8M",
    touchGrassId: "#TG-NULL77",
  },
  {
    apiEquivalentCost: "≈ $108.03",
    displayName: "max",
    note: "STILL ONLINE",
    rank: 3,
    tokenScore: "9.1M",
    touchGrassId: "#TG-BURN42",
  },
  {
    apiEquivalentCost: "≈ $92.41",
    displayName: "jules",
    rank: 4,
    tokenScore: "7.8M",
    touchGrassId: "#TG-BRANCH4",
  },
  {
    apiEquivalentCost: "≈ $75.86",
    displayName: "eli",
    rank: 5,
    tokenScore: "6.4M",
    touchGrassId: "#TG-LOOP55",
  },
  {
    apiEquivalentCost: "≈ $58.07",
    displayName: "mia",
    rank: 6,
    tokenScore: "4.9M",
    touchGrassId: "#TG-DIM420",
  },
  {
    apiEquivalentCost: "≈ $45.04",
    displayName: "theo",
    rank: 7,
    tokenScore: "3.8M",
    touchGrassId: "#TG-GRASS7",
  },
  {
    apiEquivalentCost: "≈ $28.44",
    displayName: "zara",
    rank: 8,
    tokenScore: "2.4M",
    touchGrassId: "#TG-SLEEP8",
  },
];

const SCOREBOARD_ROWS: DoomerboardRow[] = [
  {
    apiEquivalentCost: "≈ $214.96",
    displayName: "laura",
    note: "ABSOLUTELY FINE",
    rank: 1,
    tokenScore: "18.2M",
    touchGrassId: "#TG-4COLD7",
  },
  {
    apiEquivalentCost: "≈ $151.84",
    displayName: "nora",
    note: "PROMPT ENJOYER",
    rank: 2,
    tokenScore: "12.8M",
    touchGrassId: "#TG-NULL77",
  },
  {
    apiEquivalentCost: "≈ $108.03",
    displayName: "max",
    note: "STILL ONLINE",
    rank: 3,
    tokenScore: "9.1M",
    touchGrassId: "#TG-BURN42",
  },
];

const observedAt = "2026-08-07T12:00:00.000Z";
const panelReferenceTime = "2026-08-08T12:00:00.000Z";
const panelTimeZone = "Europe/Paris";

function observedUsage(observedTokens: number, apiEquivalentCostUsd: number, trendPercent: number) {
  return {
    apiEquivalentCostBasis: "published-provider-pricing",
    apiEquivalentCostCoveragePercent: null,
    apiEquivalentCostQuality: "reconciled" as const,
    apiEquivalentCostUsd,
    availability: "current" as const,
    coverage: "complete" as const,
    evidenceBasis: "provider-reported" as const,
    observedAt,
    observedTokens,
    trendPercent,
  };
}

const PANEL_USAGE: UsagePeriods = {
  scanStatus: "complete",
  sevenDays: observedUsage(71_400_000, 214.96, 14),
  thirtyDays: observedUsage(284_600_000, 856.73, 22),
  today: observedUsage(12_800_000, 38.61, -8),
};

const PANEL_PROVIDERS: ProviderPresentation[] = [
  {
    displayName: "Codex",
    presence: "detected",
    provider: "codex",
    quota: {
      availability: "current",
      observedAt,
      provider: "codex",
      quotaLanes: [
        {
          allowance: 100,
          label: "Weekly limit",
          remaining: 74,
          resetAt: "2026-08-12T14:00:00.000Z",
          unit: "percent",
        },
        {
          allowance: 100,
          label: "5-hour limit",
          remaining: 62,
          resetAt: "2026-08-08T14:40:00.000Z",
          unit: "percent",
        },
      ],
    },
    usage: {
      ...PANEL_USAGE,
      today: observedUsage(10_800_000, 32.36, -8),
      sevenDays: observedUsage(63_400_000, 190.46, 14),
      thirtyDays: observedUsage(264_600_000, 794.98, 22),
    },
  },
  {
    displayName: "Claude",
    presence: "detected",
    provider: "claude",
    quota: {
      availability: "current",
      observedAt,
      provider: "claude",
      quotaLanes: [
        {
          allowance: 100,
          label: "Weekly limit",
          remaining: 18,
          resetAt: "2026-08-13T03:00:00.000Z",
          unit: "percent",
        },
        {
          allowance: 100,
          label: "5-hour limit",
          remaining: 43,
          resetAt: "2026-08-08T14:20:00.000Z",
          unit: "percent",
        },
      ],
    },
    usage: {
      ...PANEL_USAGE,
      today: observedUsage(2_000_000, 6.25, -8),
      sevenDays: observedUsage(8_000_000, 24.5, 14),
      thirtyDays: observedUsage(20_000_000, 61.75, 22),
    },
  },
];

const noOp = () => undefined;

function ProductSpecimen({ children, className, designWidth }: ProductSpecimenProps) {
  return (
    <div
      className={`product-specimen-frame ${className}`}
      style={
        {
          "--product-specimen-width": `${designWidth}px`,
        } as ProductSpecimenStyle
      }
    >
      <div className="product-specimen-canvas">{children}</div>
    </div>
  );
}

function initialGardenTimeForRender(initialGardenTime?: GardenTime): GardenTime {
  if (initialGardenTime) return initialGardenTime;
  if (typeof document !== "undefined") {
    const prepaintTime = document.documentElement.dataset.gardenTime;
    if (isGardenTime(prepaintTime)) return prepaintTime;
  }
  return "day";
}

function SiteBrand({
  loading,
  reversed = false,
}: {
  loading?: "eager" | "lazy";
  reversed?: boolean;
}) {
  return (
    <Brand
      className={reversed ? "site-brand site-brand--reversed" : "site-brand"}
      markProps={{ loading }}
    />
  );
}

function DoomerboardSurface() {
  return (
    <section className="pb-2">
      <DoomerboardToolbar
        audience="global"
        currentProfile={{
          displayName: "nora",
          touchGrassId: "#TG-NULL77",
        }}
        onAudienceChange={noOp}
        onCopyCurrentProfile={noOp}
        onPeriodChange={noOp}
        onProviderChange={noOp}
        period="today"
        provider="combined"
        providers={PANEL_PROVIDERS}
      />
      <div className="mt-3 h-[180px]" data-slot="doomerboard-viewport">
        <DoomerboardRankings rows={GLOBAL_ROWS} />
      </div>
    </section>
  );
}

function DoomerboardScoreboard() {
  return (
    <section className="d-scoreboard-showcase" aria-label="Doomerboard highlights">
      <header>
        <strong>
          <span aria-hidden="true" />
          Doomerboard
        </strong>
        <small>Today · Combined</small>
      </header>
      <ol>
        {SCOREBOARD_ROWS.map((row) => (
          <li data-rank={row.rank} key={row.touchGrassId}>
            <span className="d-scoreboard-rank">{String(row.rank).padStart(2, "0")}</span>
            <span className="d-scoreboard-profile">
              <small>{row.note}</small>
              <strong>{row.displayName}</strong>
              <em>{row.touchGrassId}</em>
            </span>
            <b>
              {row.tokenScore}
              {row.apiEquivalentCost ? <small>{row.apiEquivalentCost}</small> : null}
            </b>
          </li>
        ))}
      </ol>
      <footer>
        <span>Public Token Usage</span>
        <span>Prompts and provider data stay on your Mac</span>
      </footer>
    </section>
  );
}

function ProductPanel({ className = "product-panel-preview" }: { className?: string }) {
  return (
    <ProductSpecimen className={className} designWidth={402}>
      <PanelShell className="product-panel-canvas product-surface" glass inert>
        <header className="flex items-center justify-between border-b border-pearl-line bg-panel-header px-4 pt-[15px] pb-3 contrast-more:border-pearl-ink">
          <div className="flex min-w-0 items-center gap-2.5">
            <Brand />
            <small className="truncate border-l border-pearl-line pl-2.5 text-[10px] text-pearl-muted contrast-more:border-pearl-ink contrast-more:text-pearl-ink">
              Live
            </small>
          </div>
          <Button
            aria-label="Open panel menu"
            size="icon"
            title="Open panel menu"
            type="button"
            variant="ghost"
          >
            <EllipsisIcon aria-hidden="true" size={19} />
          </Button>
        </header>
        {PANEL_PROVIDERS.map((provider) => (
          <ProviderCard
            key={provider.provider}
            accountLabel={provider.provider === "codex" ? "Work" : "Personal"}
            presentation={provider}
            referenceTime={panelReferenceTime}
            timeZone={panelTimeZone}
          />
        ))}
        <UsageOverview
          providers={PANEL_PROVIDERS}
          history={createUsageDemoHistory(PANEL_PROVIDERS, observedAt)}
          usage={PANEL_USAGE}
        />
        <DoomerboardSurface />
      </PanelShell>
    </ProductSpecimen>
  );
}

const sampleAccounts = {
  codex: [
    { name: "Work", weekly: 74, session: 62 },
    { name: "Personal", weekly: 39, session: 81 },
  ],
  claude: [
    { name: "Personal", weekly: 18, session: 43 },
    { name: "Work", weekly: 65, session: 27 },
  ],
};

function SampleAccounts({ provider, displayName }: ProviderPresentation) {
  // Kiro has one sign-in, so the demo has no sample accounts for it.
  if (provider === "kiro") return null;
  return (
    <fieldset className="d-account-switcher">
      <legend className="sr-only">{displayName} sample accounts</legend>
      {sampleAccounts[provider].map(({ name, weekly, session }, index) => (
        <Fragment key={name}>
          <input
            type="radio"
            name={`${displayName}-demo`}
            value={name}
            aria-label={name}
            title={name}
            defaultChecked={index === 0}
          />
          <div className="d-account-view">
            <div className="d-account-title">
              <ProviderMark provider={provider} size="large" loading="lazy" />
              <strong>{displayName}</strong>
              <span>· {name}</span>
            </div>
            {(
              [
                ["Weekly limit", weekly],
                ["5-hour limit", session],
              ] as const
            ).map(([label, remaining]) => (
              <div className="d-account-limit" key={label}>
                <span>{label}</span>
                <QuotaProgress
                  provider={provider}
                  value={remaining}
                  aria-label={`${displayName} ${name} ${label} remaining`}
                />
                <strong>{remaining}% left</strong>
              </div>
            ))}
          </div>
        </Fragment>
      ))}
    </fieldset>
  );
}

function SetupSection() {
  return (
    <section className="d-bootstrap-stage d-setup-section specimen" id="setup">
      <header>
        <h2>
          <span>Every account.</span>
          <br />
          <em>All your Macs.</em>
        </h2>
        <p>
          Keep your work and personal accounts signed in. Swipe in the menu bar to see how much you
          have left on each.
        </p>
        <p>Pair another Mac with a five-minute code. See your combined usage under one Profile.</p>
      </header>
      <figure className="d-account-demo">
        <div className="d-account-panel">
          {PANEL_PROVIDERS.map((provider) => (
            <SampleAccounts key={provider.provider} {...provider} />
          ))}
        </div>
        <figcaption>Try the dots to switch between sample accounts.</figcaption>
      </figure>
    </section>
  );
}

function InviteVariantD() {
  return (
    <div className="d-invite-d">
      <div className="d-invite-note-rain" aria-hidden="true">
        <span>“One more prompt.”</span>
        <span>“No need to review.”</span>
        <span>“It’s a harness problem.”</span>
        <span>“It’s not a loop. It’s orchestration.”</span>
        <span>“It’s a reasoning graph.”</span>
        <span>“Human in the loop. Eventually.”</span>
        <span>
          “<b className="d-diff-add">+24,982</b> <b className="d-diff-delete">−842</b>. LGTM.”
        </span>
        <span>“We reinvented while(true).”</span>
        <span>“The diff has a scrollbar.”</span>
        <span>“That’s good AI slop right there.”</span>
        <span>“Is it AGI yet?”</span>
        <span>“There’s a skill for that.”</span>
        <span>“I approve for a living.”</span>
        <span>“There’s an MCP for that.”</span>
        <span>“Glad I learned algorithms.”</span>
        <span>“10x engineer. $200/month.”</span>
        <span>“Who wrote this? Yes.”</span>
        <span>“CI is green again.”</span>
        <span>“The hallucination compiles.”</span>
        <span>“No AI was harmed writing this.”</span>
      </div>
      <header>
        <h2>
          Vibe code alone.
          <br />
          <em>Tokenmaxx together.</em>
        </h2>
        <p>Add your friends. Compare token usage. Keep every prompt private.</p>
        <a
          className="d-macos-download"
          data-analytics-event="download clicked"
          data-analytics-placement="invite"
          data-download-link
          href={downloadFallbackUrl}
        >
          <img alt="" src={appleLogo} />
          Download for macOS
        </a>
      </header>
    </div>
  );
}

function InviteSection() {
  return (
    <section className="d-recruit-stage d-invite-variant-d specimen">
      <InviteVariantD />
    </section>
  );
}

function TouchGrassInstallItem() {
  return (
    <div className="d-install-item d-install-touchgrass">
      <DesktopAppIcon className="d-install-app-icon" decoding="async" loading="lazy" size="large" />
      <strong>TouchGrassBar</strong>
      <small>Drag to install</small>
    </div>
  );
}

function ApplicationsInstallItem() {
  return (
    <div className="d-install-item d-install-applications">
      <span className="d-applications-folder" aria-hidden="true">
        <b>A</b>
      </span>
      <strong>Applications</strong>
      <small>Then open from the menu bar</small>
    </div>
  );
}

function DownloadSection() {
  return (
    <section className="d-release specimen" id="download">
      <div className="d-release-copy">
        <span>Ready when your Mac is</span>
        <h2>
          <span>A tiny monument</span>
          <span>to your token problem.</span>
        </h2>
        <p>See how your Codex and Claude token usage compares with friends.</p>
        <a
          className="d-macos-download compact"
          data-analytics-event="download clicked"
          data-analytics-placement="release"
          data-download-link
          href={downloadFallbackUrl}
        >
          <img alt="" src={appleLogo} />
          Download for macOS
        </a>
      </div>
      <div className="d-release-install" aria-label="Install TouchGrassBar in Applications">
        <TouchGrassInstallItem />
        <span className="d-install-arrow" aria-hidden="true">
          →
        </span>
        <ApplicationsInstallItem />
      </div>
    </section>
  );
}

export default function LandingExperience({ initialGardenTime }: LandingExperienceProps) {
  const gardenTime = initialGardenTimeForRender(initialGardenTime);
  const heroCopy = GARDEN_COPY[gardenTime];

  return (
    <main className="direction direction-d identity-native" id="main-content">
      <header className="d-menubar">
        <div className="d-brand">
          <SiteBrand reversed />
        </div>
        <a
          className="d-header-download"
          data-analytics-event="download clicked"
          data-analytics-placement="header"
          data-download-link
          href={downloadFallbackUrl}
        >
          <img alt="" src={appleLogo} />
          Download for macOS
        </a>
      </header>

      <section
        className={`d-garden-hero garden-${gardenTime} d-time-instant`}
        suppressHydrationWarning
      >
        {(["dawn", "day", "golden", "night"] as const).map((time) => (
          <div
            className={`d-time-layer ${time === gardenTime ? "active" : ""} time-${time}`}
            data-garden-layer={time}
            key={time}
            suppressHydrationWarning
          />
        ))}
        <div className="d-mist-layer" />
        <div className="d-life-layer" aria-hidden="true">
          {Array.from({ length: 24 }, (_, index) => (
            <i className={index >= 14 ? "day-only" : undefined} key={index} />
          ))}
        </div>
        <div className="d-hero-inner">
          <div className="d-hero-copy">
            <span>Built for Codex & Claude</span>
            <h1>
              <span data-garden-copy-line="0" suppressHydrationWarning>
                {heroCopy[0]}
              </span>
              <br />
              <span data-garden-copy-line="1" suppressHydrationWarning>
                {heroCopy[1]}
              </span>
              <br />
              <em data-garden-copy-line="2" suppressHydrationWarning>
                {heroCopy[2]}
              </em>
            </h1>
            <p>Check each account’s limits in your menu bar. Compare token usage with friends.</p>
            <a
              className="d-macos-download"
              data-analytics-event="download clicked"
              data-analytics-placement="hero"
              data-download-link
              href={downloadFallbackUrl}
            >
              <img alt="" src={appleLogo} />
              Download for macOS
            </a>
          </div>
          <ProductPanel />
        </div>
      </section>

      <SetupSection />

      <section className="d-board-stage d-bar-only-stage" id="doomerboard">
        <header className="d-board-stage-copy">
          <h2>
            One board to rank them all.
            <br />
            <em>The Doomerboard.</em>
          </h2>
          <p>See who burned the most tokens and who still remembers daylight.</p>
        </header>
        <DoomerboardScoreboard />
      </section>

      <InviteSection />

      <DownloadSection />

      <footer className="d-footer">
        <div className="d-footer-brand">
          <SiteBrand loading="lazy" reversed />
          <span>Open Source. Public usage. Private work.</span>
        </div>
        <nav aria-label="Project links">
          <a
            data-analytics-event="outbound link clicked"
            data-analytics-placement="github"
            href="https://github.com/FabienGreard/TouchGrassBar"
            rel="noreferrer"
            target="_blank"
          >
            <img alt="" src={githubLogo} />
            <span>Star on GitHub</span>
          </a>
          <a
            data-analytics-event="outbound link clicked"
            data-analytics-placement="x"
            href="https://x.com/FabienGreard"
            rel="noreferrer"
            target="_blank"
          >
            <img alt="" src={xLogo} />
            <span>@FabienGreard</span>
          </a>
        </nav>
      </footer>
    </main>
  );
}
