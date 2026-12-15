import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type { AccountSummary, CodingProvider } from "@touchgrass/contracts";
import { Button, QuotaProgress } from "@touchgrass/ui";
import { useState } from "react";

import { providerAccounts } from "@/native-state/tauri-provider-accounts-adapter";
import { ProviderAccountSetup } from "./provider-account-setup";

export type ProviderAccountsAdapter = typeof providerAccounts;

type ProviderProps = {
  accountAdapter?: ProviderAccountsAdapter | undefined;
  displayName: string;
  provider: CodingProvider;
};

function AccountQuota({ account, label }: { account: AccountSummary; label: string }) {
  if (!account.connected) return <span>Disconnected</span>;
  const quota = account.quota;
  return (
    <div className="grid gap-2">
      {account.reading === "failed" ? (
        <span>Could not read the account. Check the login and folder.</span>
      ) : null}
      {account.reading === "partial" && quota?.provider === "codex" ? (
        <span>Usage history may be incomplete.</span>
      ) : null}
      {!quota || quota.availability === "unavailable" ? (
        <span>Quota unavailable</span>
      ) : (
        quota.quotaLanes.map((lane) => {
          const percent = lane.unit === "percent" ? lane.remaining : null;
          return (
            <div className="grid gap-1" key={lane.label}>
              <div className="flex flex-wrap items-baseline gap-x-2">
                <span>{lane.label}</span>
                {lane.resetAt ? (
                  <span className="text-[10px]">
                    Resets{" "}
                    {new Date(lane.resetAt).toLocaleString(undefined, {
                      month: "short",
                      day: "numeric",
                      hour: "numeric",
                      minute: "2-digit",
                    })}
                  </span>
                ) : null}
                <span className="ml-auto font-semibold text-sheet-ink tabular-nums">
                  {lane.remaining == null
                    ? "Unavailable"
                    : percent != null
                      ? `${Math.round(percent)}% left`
                      : `${lane.remaining} ${lane.unit} left`}
                </span>
              </div>
              {percent != null ? (
                <QuotaProgress
                  aria-label={`${label} ${lane.label.toLowerCase()} remaining`}
                  provider={quota.provider}
                  size="secondary"
                  value={percent}
                />
              ) : null}
            </div>
          );
        })
      )}
      {account.reading === "partial" &&
      quota?.provider === "claude" &&
      quota.quotaLanes.length === 1 ? (
        <span>
          {quota.quotaLanes[0]?.label === "Weekly limit" ? "5-hour limit" : "Weekly limit"}{" "}
          unavailable
        </span>
      ) : null}
    </div>
  );
}

function AccountList({ accountAdapter = providerAccounts, displayName, provider }: ProviderProps) {
  const [page, setPage] = useState(0);
  const [dialog, setDialog] = useState<{
    account: AccountSummary | null;
    trigger: HTMLElement;
  } | null>(null);
  const [notice, setNotice] = useState("");
  const cache = useQueryClient();
  const refresh = () => cache.invalidateQueries({ queryKey: ["provider-accounts", provider] });
  const accounts = useQuery({
    queryKey: ["provider-accounts", provider, page],
    queryFn: () => accountAdapter.read(provider, page),
    retry: false,
    refetchInterval: 5_000,
  });
  const change = useMutation({
    mutationFn: ({
      action,
      account,
    }: {
      action: "connect" | "select" | "copy";
      account: AccountSummary;
    }) => {
      if (action === "select") return accountAdapter.select(provider, account.slot);
      if (action === "copy") return accountAdapter.copyLaunchCommand(provider, account.slot);
      return accountAdapter.setConnected(provider, account.slot, !account.connected);
    },
    onMutate: () => setNotice(""),
    onSuccess: (status, { action, account }) => {
      if (status !== "saved") return;
      if (action === "copy") {
        setNotice(
          accountAdapter === providerAccounts
            ? "Command copied. Paste it in Terminal to use this profile."
            : "Preview only. The clipboard did not change.",
        );
        return;
      }
      if (action === "connect" && account.connected)
        setNotice("Disconnected. Your sign-in and recorded usage stay on this Mac.");
      return refresh();
    },
  });
  const current = accounts.data?.status === "available" ? accounts.data : null;
  function showPage(next: number) {
    change.reset();
    setPage(next);
  }

  return (
    <div className="grid gap-3 px-4 pb-4 text-[11px] leading-4 text-sheet-muted">
      {accounts.data?.status === "unavailable" || accounts.isError ? (
        <span role="alert">Could not read the accounts.</span>
      ) : null}
      {current?.accounts.map((account) => {
        const action = account.connected ? "Disconnect" : "Reconnect";
        const label = account.name ?? `${displayName} account ${account.slot}`;
        return (
          <div className="grid min-w-0 gap-1.5 border-t border-sheet-line pt-3" key={account.slot}>
            <div className="flex flex-wrap items-center gap-1.5">
              <strong className="[overflow-wrap:anywhere] text-sheet-ink">{label}</strong>
              {account.slot === 1 ? <span>Default</span> : null}
              {account.selected ? (
                <span className="ml-auto rounded-md bg-pearl-ink/5 px-2 py-1 text-[10px] font-semibold">
                  Menu bar
                </span>
              ) : account.connected ? (
                <Button
                  aria-label={`Show ${label} in menu bar`}
                  type="button"
                  className="ml-auto text-[10px]"
                  variant="secondary"
                  disabled={change.isPending}
                  onClick={() => change.mutate({ action: "select", account })}
                >
                  Show in menu bar
                </Button>
              ) : null}
            </div>
            <AccountQuota account={account} label={label} />
            <div className="-ml-1.5 flex flex-wrap items-center gap-1">
              <Button
                aria-label={`Rename ${label}`}
                className="h-6 text-[11px]"
                type="button"
                size="quiet"
                variant="ghost"
                disabled={change.isPending}
                onClick={(event) => setDialog({ account, trigger: event.currentTarget })}
              >
                Rename
              </Button>
              {account.managed && account.connected ? (
                <Button
                  aria-label={`Copy launch command for ${label}`}
                  className="h-6 text-[11px]"
                  type="button"
                  size="quiet"
                  variant="ghost"
                  disabled={change.isPending}
                  onClick={() => change.mutate({ action: "copy", account })}
                >
                  Copy launch command
                </Button>
              ) : null}
              <Button
                aria-label={`${action} ${label}`}
                size="quiet"
                className="ml-auto h-6 text-[11px]"
                disabled={change.isPending}
                onClick={() => change.mutate({ action: "connect", account })}
                type="button"
                variant="ghost"
              >
                {action}
              </Button>
            </div>
          </div>
        );
      })}
      {page > 0 || current?.hasMore ? (
        <div className="flex items-center justify-between">
          <Button
            aria-label={`Previous ${displayName} accounts`}
            type="button"
            variant="ghost"
            className="h-7 py-0 text-[11px]"
            disabled={page === 0 || change.isPending}
            onClick={() => showPage(page - 1)}
          >
            Previous
          </Button>
          <span aria-live="polite">Page {page + 1}</span>
          <Button
            aria-label={`Next ${displayName} accounts`}
            type="button"
            variant="ghost"
            className="h-7 py-0 text-[11px]"
            disabled={!current?.hasMore || change.isPending}
            onClick={() => showPage(page + 1)}
          >
            Next
          </Button>
        </div>
      ) : null}
      <Button
        className="h-7 justify-self-start py-0 text-[11px]"
        disabled={change.isPending}
        onClick={(event) => {
          change.reset();
          setNotice("");
          setDialog({ account: null, trigger: event.currentTarget });
        }}
        type="button"
        variant="secondary"
      >
        Add {displayName} account…
      </Button>
      {notice ? (
        <span role="status" className="[overflow-wrap:anywhere]">
          {notice}
        </span>
      ) : null}
      {dialog ? (
        <ProviderAccountSetup
          {...dialog}
          provider={provider}
          displayName={displayName}
          adapter={accountAdapter}
          onClose={() => setDialog(null)}
          onSaved={(label, step) => {
            setDialog(null);
            if (step === "signIn" && accountAdapter === providerAccounts)
              setNotice(
                `${label} connected. Use Copy launch command to start this profile in Terminal.`,
              );
            else if (step !== "rename") setNotice(`${label} connected.`);
            if (step === "signIn" && current?.accounts.length === 8 && !current.hasMore)
              showPage(page + 1);
            void refresh();
          }}
        />
      ) : null}
      {change.data === "unavailable" || change.isError ? (
        <span role="alert">Could not complete the action. Try again.</span>
      ) : null}
    </div>
  );
}

export function ProviderAccounts(props: ProviderProps) {
  const [expanded, setExpanded] = useState(false);
  return (
    <div className="grid gap-2">
      <Button
        aria-expanded={expanded}
        className="h-7 justify-self-start py-0 text-[11px]"
        onClick={() => setExpanded(!expanded)}
        type="button"
        variant="ghost"
      >
        Manage {props.displayName} accounts
      </Button>
      {expanded ? <AccountList {...props} /> : null}
    </div>
  );
}
