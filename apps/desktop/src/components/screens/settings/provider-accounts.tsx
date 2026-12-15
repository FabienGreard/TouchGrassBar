import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type { AccountSummary, CodingProvider } from "@touchgrass/contracts";
import { Button } from "@touchgrass/ui";
import { useState } from "react";

import { EditableAccountName } from "./editable-account-name";
import { providerAccounts } from "@/native-state/tauri-provider-accounts-adapter";
import { ProviderAccountSetup } from "./provider-account-setup";

export type ProviderAccountsAdapter = typeof providerAccounts;

type ProviderProps = {
  accountAdapter?: ProviderAccountsAdapter | undefined;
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
      {account.reading === "partial" && quota?.provider === "codex" ? (
        <span>Usage history may be incomplete.</span>
      ) : null}
      {!quota || quota.availability === "unavailable" ? (
        <span>Quota unavailable</span>
      ) : (
        quota.quotaLanes.map((lane) => (
          <span key={lane.label}>
            {lane.label} ·{" "}
            {lane.remaining == null
              ? "Unavailable"
              : lane.unit === "percent"
                ? `${Math.round(lane.remaining)}% left`
                : `${lane.remaining} ${lane.unit} left`}
            {lane.resetAt
              ? ` · Reset ${new Date(lane.resetAt).toLocaleString(undefined, {
                  month: "short",
                  day: "numeric",
                  hour: "numeric",
                  minute: "2-digit",
                })}`
              : null}
          </span>
        ))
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
  const [setupTrigger, setSetupTrigger] = useState<HTMLElement | null>(null);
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
          <div
            className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] items-center gap-3 border-t border-sheet-line pt-3"
            key={account.slot}
          >
            <div className="grid min-w-0 grid-cols-1 gap-1">
              <div className="flex min-w-0 items-center gap-1 text-[10px]">
                <div className="flex min-w-0 text-[11px] font-semibold text-sheet-ink">
                  <EditableAccountName
                    disabled={change.isPending}
                    label={label}
                    name={account.name ?? null}
                    onSave={async (name) => {
                      setNotice("");
                      if ((await accountAdapter.rename(provider, account.slot, name)) !== "saved")
                        return false;
                      await refresh();
                      return true;
                    }}
                  />
                </div>
                {account.slot === 1 ? <span className="shrink-0">· Default</span> : null}
                {account.connected ? <span aria-hidden="true">·</span> : null}
                {account.connected && account.selected ? (
                  <span className="shrink-0">Menu bar</span>
                ) : account.connected ? (
                  <Button
                    aria-label={`Show ${label} in menu bar`}
                    type="button"
                    size="link"
                    variant="link"
                    disabled={change.isPending}
                    onClick={() => change.mutate({ action: "select", account })}
                  >
                    Show in menu bar
                  </Button>
                ) : null}
              </div>
              <AccountQuota account={account} />
              {account.managed && account.connected ? (
                <Button
                  aria-label={`Copy launch command for ${label}`}
                  className="justify-self-start"
                  type="button"
                  size="link"
                  variant="link"
                  disabled={change.isPending}
                  onClick={() => change.mutate({ action: "copy", account })}
                >
                  Copy launch command
                </Button>
              ) : null}
            </div>
            <Button
              aria-label={`${action} ${label}`}
              className="h-7 py-0 text-[11px]"
              disabled={change.isPending}
              onClick={() => change.mutate({ action: "connect", account })}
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
        onClick={(event) => {
          change.reset();
          setNotice("");
          setSetupTrigger(event.currentTarget);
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
      {setupTrigger ? (
        <ProviderAccountSetup
          trigger={setupTrigger}
          provider={provider}
          displayName={displayName}
          adapter={accountAdapter}
          onClose={() => setSetupTrigger(null)}
          onSaved={(label, step) => {
            setSetupTrigger(null);
            if (step === "signIn" && accountAdapter === providerAccounts)
              setNotice(
                `${label} connected. Use Copy launch command to start this profile in Terminal.`,
              );
            else setNotice(`${label} connected.`);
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
