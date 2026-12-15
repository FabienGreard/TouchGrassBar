import { useMutation, useQuery } from "@tanstack/react-query";
import type { AccountSummary, CodingProvider } from "@touchgrass/contracts";
import { Button } from "@touchgrass/ui";
import { useState } from "react";

import { providerAccounts } from "@/native-state/tauri-provider-accounts-adapter";

type ProviderProps = {
  displayName: string;
  provider: CodingProvider;
};

function AccountQuota({ account }: { account: AccountSummary }) {
  if (!account.connected) return <span>Disconnected</span>;
  const quota = account.quota;
  return (
    <div className="grid gap-0.5">
      {account.failed ? <span>Data incomplete. Check the login and folder.</span> : null}
      {!quota || quota.availability === "unavailable" ? (
        <span>Quota unavailable</span>
      ) : (
        <>
          {account.failed || quota.availability === "stale" ? <span>Last known quota</span> : null}
          {quota.quotaLanes.map((lane) => (
            <span key={lane.label}>
              {lane.label} ·{" "}
              {lane.remaining == null ? "Unavailable" : `${Math.round(lane.remaining)}% left`}
              {lane.resetAt ? ` · Reset ${new Date(lane.resetAt).toLocaleString()}` : null}
            </span>
          ))}
        </>
      )}
    </div>
  );
}

function AccountList({ displayName, provider }: ProviderProps) {
  const accounts = useQuery({
    queryKey: ["provider-accounts", provider],
    queryFn: () => providerAccounts.read(provider),
    retry: false,
    refetchInterval: 5_000,
  });
  const change = useMutation({
    mutationFn: (account: AccountSummary | null) =>
      account
        ? providerAccounts.setConnected(provider, account.slot, !account.connected)
        : providerAccounts.add(provider),
    onSuccess: () => accounts.refetch(),
  });

  return (
    <div className="grid gap-3 px-4 pb-4 text-[11px] leading-4 text-sheet-muted">
      <p className="m-0">
        Select the {provider === "codex" ? "CODEX_HOME" : "CLAUDE_CONFIG_DIR"} folder for another
        signed-in account. The panel shows the first connected account’s quota. Disconnecting keeps
        recorded usage and leaves the coding tool signed in.
      </p>
      {accounts.isError ? <span role="alert">Could not read the accounts.</span> : null}
      {accounts.data?.map((account) => {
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
      <Button
        className="h-7 justify-self-start py-0 text-[11px]"
        disabled={change.isPending}
        onClick={() => change.mutate(null)}
        type="button"
        variant="secondary"
      >
        Add {displayName} account…
      </Button>
      {change.isError ? (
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
