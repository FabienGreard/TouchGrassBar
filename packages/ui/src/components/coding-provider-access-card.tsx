import type { ReactNode } from "react";
import type { CodingProvider } from "@touchgrass/contracts";

import {
  codingProviderAccessStates,
  type CodingProviderAccessState,
} from "../lib/coding-provider-access";
import { Button } from "./button";
import { ProviderConnectionCard } from "./provider-connection-card";
import { Switch } from "./switch";

const providerInstallationGuides: Record<CodingProvider, string> = {
  claude: "https://docs.anthropic.com/en/docs/claude-code/getting-started",
  codex: "https://developers.openai.com/codex/cli/",
  kiro: "https://kiro.dev/docs/cli/",
};

function CodingProviderAccessCard({
  accountAction,
  busy = false,
  children,
  displayName: label,
  enabled,
  installationGuideFailed = false,
  onCheck,
  onEnabledChange,
  onOpenInstallationGuide,
  provider,
  savingEnabled = false,
  state,
}: {
  accountAction?: ReactNode;
  busy?: boolean;
  children?: ReactNode;
  displayName: string;
  enabled?: boolean | undefined;
  installationGuideFailed?: boolean;
  onCheck?: (() => void) | undefined;
  onEnabledChange?: ((enabled: boolean) => void) | undefined;
  onOpenInstallationGuide?: (() => void) | undefined;
  provider: CodingProvider;
  savingEnabled?: boolean | undefined;
  state: CodingProviderAccessState;
}) {
  const settings = enabled !== undefined;
  const detailTitle = settings ? "block text-[12px] font-medium" : "block text-[10px]";
  const detailText = settings
    ? "mt-1 block text-[11px] leading-4"
    : "mt-1 block text-[9px] leading-4";
  let copy: string | undefined;
  if (enabled === false) {
    copy = `${label} is turned off. Its quota and usage are excluded from totals.`;
  } else if (state === "unavailable") {
    copy = `TouchGrassBar could not check ${label} on this Mac. It will try again.`;
  } else if (state === "detected") {
    if (!settings)
      copy = `${label} was detected on this Mac. No credentials or private provider data were read.`;
  } else if (state === "needs-access") {
    copy = `${label} is installed, but TouchGrassBar cannot read its local state yet.`;
  } else {
    copy = `${label} was not found in Applications or your command-line tools.`;
  }
  const statusTone: "attention" | "neutral" | "ready" =
    enabled === false
      ? "neutral"
      : state === "detected"
        ? "ready"
        : state === "needs-access"
          ? "attention"
          : "neutral";
  const checkAction =
    enabled === false || state === "detected" || onCheck === undefined ? null : (
      <Button
        aria-label={busy ? `Checking ${label}` : `Check ${label} again`}
        className={settings ? "-mr-3" : undefined}
        disabled={busy}
        onClick={onCheck}
        size={settings ? "settings" : "quiet"}
        type="button"
        variant="ghost"
      >
        {busy ? "Checking…" : "Check again"}
      </Button>
    );
  const controls = settings ? (
    <div className="ml-auto flex items-center gap-4">
      {accountAction}
      <Switch
        aria-label={`Show ${label} and include its quota and usage in totals`}
        checked={enabled}
        disabled={savingEnabled || onEnabledChange === undefined}
        {...(onEnabledChange === undefined ? {} : { onCheckedChange: onEnabledChange })}
      />
    </div>
  ) : undefined;

  return (
    <ProviderConnectionCard
      action={checkAction}
      aria-label={settings ? label : undefined}
      className={
        settings
          ? "gap-x-3 border-sheet-row-border bg-sheet-row px-4 py-3.5 shadow-none"
          : undefined
      }
      controls={controls}
      data-coding-provider-access-state={state}
      data-provider-enabled={enabled}
      description={copy}
      detail={
        enabled === false || state === "unavailable" ? undefined : state === "needs-access" ? (
          <div className="mt-3 rounded-[9px] border border-[#e3d1a6] bg-[#fff8e8] px-3 py-2.5">
            <strong className={detailTitle}>Finish local access</strong>
            <small className={`${detailText} text-[#6d5a32]`}>
              Open {label} once and finish its local setup, then return here.
            </small>
          </div>
        ) : state === "not-installed" ? (
          <div className="mt-3 rounded-[9px] border border-sheet-line bg-[#20263d06] px-3 py-2.5">
            <strong className={detailTitle}>Connect {label}</strong>
            <small className={`${detailText} text-sheet-muted`}>
              Install {label}, open it once, then return here so TouchGrassBar can detect it.
            </small>
            <Button
              asChild
              className={settings ? "mt-1 text-[11px]" : "mt-1"}
              size="link"
              variant="link"
            >
              <a
                aria-label={`Open the official ${label} installation guide`}
                href={providerInstallationGuides[provider]}
                onClick={
                  onOpenInstallationGuide === undefined
                    ? undefined
                    : (event) => {
                        event.preventDefault();
                        onOpenInstallationGuide();
                      }
                }
                rel="noreferrer"
                target="_blank"
              >
                Official installation guide
              </a>
            </Button>
            {installationGuideFailed && (
              <small className={`${detailText} text-sheet-muted`} role="alert">
                Could not open your browser. Try again.
              </small>
            )}
          </div>
        ) : undefined
      }
      label={label}
      provider={provider}
      status={
        enabled === false
          ? "Excluded"
          : (codingProviderAccessStates.find(({ key }) => key === state)?.label ?? state)
      }
      statusTone={statusTone}
    >
      {children}
    </ProviderConnectionCard>
  );
}

export { CodingProviderAccessCard };
