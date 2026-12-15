import { useMutation, useQuery } from "@tanstack/react-query";
import type { AccountSummary, CodingProvider } from "@touchgrass/contracts";
import { Button } from "@touchgrass/ui";
import { useState } from "react";

import { providerAccounts as nativeProviderAccounts } from "@/native-state/tauri-provider-accounts-adapter";

type ProviderProps = {
  providerAccounts?: typeof nativeProviderAccounts | undefined;
  displayName: string;
  provider: CodingProvider;
};

function AccountQuota({ account }: { account: AccountSummary }) {
  if (!account.connected) return <span>Disconnected</span>;
  const quota = account.quota;
  return (
    <div className="grid gap-0.5">
      {account.reading === "failed" ? (
        <span>Could not read the account. Check the login and folder.</span>
      ) : null}
      {account.reading === "partial" ? <span>Some account data is unavailable.</span> : null}
      {!quota || quota.availability === "unavailable" ? (
        <span>Quota unavailable</span>
      ) : (
        quota.quotaLanes.map((lane) => (
          <span key={lane.label}>
            {lane.label} ·{" "}
            {lane.remaining == null ? "Unavailable" : `${Math.round(lane.remaining)}% left`}
            {lane.resetAt ? ` · Reset ${new Date(lane.resetAt).toLocaleString()}` : null}
          </span>
        ))
      )}
    </div>
  );
}

function AccountList({
  displayName,
  provider,
  providerAccounts = nativeProviderAccounts,
}: ProviderProps) {
  const [page, setPage] = useState(0);
  const accounts = useQuery({
    queryKey: ["provider-accounts", provider, page],
    queryFn: () => providerAccounts.read(provider, page),
    retry: false,
    refetchInterval: 5_000,
  });
  const change = useMutation({
    mutationFn: (account: AccountSummary | null) =>
      account
        ? providerAccounts.setConnected(provider, account.slot, !account.connected)
        : providerAccounts.add(provider),
    onSuccess: (status) => (status === "saved" ? accounts.refetch() : undefined),
  });
  const current = accounts.data?.status === "available" ? accounts.data : null;
  function showPage(next: number) {
    change.reset();
    setPage(next);
  }

  return (
    <div className="grid gap-3 px-4 pb-4 text-[11px] leading-4 text-sheet-muted">
      <p className="m-0">
        {import.meta.env.DEV && providerAccounts !== nativeProviderAccounts ? (
          "This preview uses sample accounts and quotas. Reload the page to reset changes."
        ) : (
          <>
            Select the {provider === "codex" ? "CODEX_HOME" : "CLAUDE_CONFIG_DIR"} folder for
            another signed-in account. The panel shows the first connected account’s quota.
            Disconnecting keeps recorded usage and leaves the coding tool signed in.
          </>
        )}
      </p>
      {accounts.data?.status === "unavailable" || accounts.isError ? (
        <span role="alert">Could not read the accounts.</span>
      ) : null}
      {current?.accounts.map((account) => {
        const action = account.connected ? "Disconnect" : "Reconnect";
        return (
          <div
            className="flex items-center justify-between gap-3 border-t border-sheet-line pt-3"
            key={account.slot}
          >
            <div className="grid gap-1">
              <strong className="text-sheet-ink">
                {displayName} account {account.slot}
                {account.slot === 1 ? " · Default" : ""}
              </strong>
              <AccountQuota account={account} />
            </div>
            <Button
              aria-label={`${action} ${displayName} account ${account.slot}`}
              className="h-7 py-0 text-[11px]"
              disabled={change.isPending}
              onClick={() => change.mutate(account)}
              type="button"
              variant="ghost"
            >
              {action}
            </Button>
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
        onClick={() => change.mutate(null)}
        type="button"
        variant="secondary"
      >
        Add {displayName} account…
      </Button>
      {change.data === "unavailable" || change.isError ? (
        <span role="alert">Could not change the account. Check the folder and try again.</span>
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
