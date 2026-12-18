import type { CodingProvider, ProviderPresentation } from "@touchgrass/contracts";

import { Doomerboard } from "@/components/panel/doomerboard";
import { ProviderCard } from "@/components/panel/provider-card";
import { UsageOverview } from "@/components/panel/usage-overview";

const loadingUsage = {
  scanStatus: "unavailable",
  sevenDays: { availability: "unavailable" },
  thirtyDays: { availability: "unavailable" },
  today: { availability: "unavailable" },
} as const;

const loadingProviders = [
  {
    displayName: "Codex",
    presence: "unavailable",
    provider: "codex",
    quota: { availability: "unavailable", provider: "codex", quotaLanes: [] },
    usage: loadingUsage,
  },
  {
    displayName: "Claude",
    presence: "unavailable",
    provider: "claude",
    quota: {
      availability: "unavailable",
      provider: "claude",
      quotaLanes: [],
    },
    usage: loadingUsage,
  },
  {
    displayName: "Kiro",
    presence: "unavailable",
    provider: "kiro",
    quota: { availability: "unavailable", provider: "kiro", quotaLanes: [] },
    usage: loadingUsage,
  },
] as const satisfies readonly ProviderPresentation[];

type LoadingPanelProps = {
  loading?: boolean;
  providerEnabled?: Readonly<Record<CodingProvider, boolean>> | undefined;
};

function LoadingPanel({ loading = true, providerEnabled }: LoadingPanelProps) {
  const visible = loadingProviders.filter(({ provider }) => providerEnabled?.[provider] !== false);
  return (
    <div
      aria-busy={loading || undefined}
      aria-label={loading ? "Loading local provider state" : "Local provider state unavailable"}
      data-slot="loading-panel"
      role={loading ? "status" : undefined}
    >
      {loading ? <span className="sr-only">Reading the local snapshot…</span> : null}
      <div aria-hidden="true" className="pointer-events-none" inert>
        <div>
          {visible.map((provider) => (
            <ProviderCard
              key={provider.provider}
              presentation={
                loading
                  ? { ...provider, usage: { ...loadingUsage, scanStatus: "indexing" } }
                  : provider
              }
            />
          ))}
        </div>
        <UsageOverview usage={loadingUsage} providers={visible} />
        <Doomerboard />
      </div>
    </div>
  );
}

export { LoadingPanel };
export type { LoadingPanelProps };
