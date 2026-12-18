import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type { AccountSummary, CodingProvider } from "@touchgrass/contracts";
import { Button } from "@touchgrass/ui";
import { startTransition, useOptimistic, useState, type ComponentProps } from "react";

import { CodingProviderAccessCard } from "@/components/provider-access/card";
import { providerAccounts } from "@/native-state/tauri-provider-accounts-adapter";

import { EditableAccountName } from "./editable-account-name";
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
          <div className="flex flex-wrap gap-x-3 tabular-nums" key={lane.label}>
            <span className="min-w-20">{lane.label}</span>
            <span className="min-w-16 font-medium text-sheet-ink">
              {lane.remaining == null
                ? "Unavailable"
                : lane.unit === "percent"
                  ? `${Math.round(lane.remaining)}% left`
                  : `${lane.remaining} ${lane.unit} left`}
            </span>
            {lane.resetAt ? (
              <span>
                Reset{" "}
                {new Date(lane.resetAt).toLocaleString(undefined, {
                  month: "short",
                  day: "numeric",
                  hour: "numeric",
                  minute: "2-digit",
                })}
              </span>
            ) : null}
          </div>
        ))
      )}
      {account.reading === "partial" &&
      quota?.provider === "claude" &&
      quota.quotaLanes.length === 1 ? (
        <div className="flex flex-wrap gap-x-3">
          <span className="min-w-20">
            {quota.quotaLanes[0]?.label === "Weekly limit" ? "5-hour limit" : "Weekly limit"}
          </span>
          <span>Unavailable</span>
        </div>
      ) : null}
    </div>
  );
}

function AccountRow({
  account,
  busy,
  displayName,
  pendingName,
  renameFailed,
  onChange,
  onRename,
}: {
  account: AccountSummary;
  busy: boolean;
  displayName: string;
  pendingName: string | undefined;
  renameFailed: boolean;
  onChange: (action: "connect" | "copy") => void;
  onRename: (name: string) => void;
}) {
  const label = pendingName ?? account.name ?? `${displayName} account ${account.slot}`;
  const action = account.connected ? "Disconnect" : "Reconnect";

  return (
    <div
      className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] items-center gap-x-3 gap-y-1 border-t border-sheet-line pt-3"
      role="group"
      aria-label={label}
    >
      <div className="flex min-w-0 items-center gap-2 text-[11px]">
        <div className="flex min-w-0 text-sheet-ink">
          <EditableAccountName
            disabled={busy || pendingName !== undefined}
            label={label}
            onSave={onRename}
          />
        </div>
        {account.slot === 1 ? <span className="shrink-0">Default</span> : null}
      </div>
      <Button
        aria-label={`${action} ${label}`}
        className="-mr-3"
        size="settings"
        disabled={busy}
        onClick={() => onChange("connect")}
        type="button"
        variant="ghost"
      >
        {action}
      </Button>
      <div className="col-span-full grid gap-2">
        {renameFailed ? (
          <span role="alert">Could not save the account name. Try again.</span>
        ) : null}
        <AccountQuota account={account} />
        {account.managed && account.connected ? (
          <Button
            aria-label={`Copy launch command for ${label}`}
            className="justify-self-start text-[11px]"
            type="button"
            size="link"
            variant="link"
            disabled={busy}
            onClick={() => onChange("copy")}
          >
            Copy launch command
          </Button>
        ) : null}
      </div>
    </div>
  );
}

const noRenames: Partial<Record<number, string>> = {};

function AccountList({ accountAdapter = providerAccounts, displayName, provider }: ProviderProps) {
  const [page, setPage] = useState(0);
  const [setupTrigger, setSetupTrigger] = useState<HTMLElement | null>(null);
  const [notice, setNotice] = useState("");
  const [failedRename, setFailedRename] = useState<number | null>(null);
  // Read the refreshed query in the same render that removes the optimistic name.
  const [pendingNames, showName] = useOptimistic(
    noRenames,
    (names, { slot, name }: { slot: number; name: string }) => ({ ...names, [slot]: name }),
  );
  const cache = useQueryClient();
  const refresh = () => cache.invalidateQueries({ queryKey: ["provider-accounts", provider] });
  const accounts = useQuery({
    queryKey: ["provider-accounts", provider, page],
    queryFn: () => accountAdapter.read(provider, page),
    retry: false,
    refetchInterval: 5_000,
  });
  const change = useMutation({
    mutationFn: ({ action, account }: { action: "connect" | "copy"; account: AccountSummary }) => {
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
  function rename(slot: number, name: string) {
    setNotice("");
    setFailedRename(null);
    startTransition(async () => {
      showName({ slot, name });
      const result = await accountAdapter.rename(provider, slot, name).catch(() => "unavailable");
      if (result === "saved") await refresh();
      else setFailedRename(slot);
    });
  }

  function showPage(next: number) {
    change.reset();
    setFailedRename(null);
    setPage(next);
  }

  return (
    <div className="grid gap-3 text-[12px] leading-[18px] text-sheet-muted">
      {accounts.data?.status === "unavailable" || accounts.isError ? (
        <span role="alert">Could not read the accounts.</span>
      ) : null}
      {current?.accounts.map((account) => (
        <AccountRow
          key={account.slot}
          account={account}
          displayName={displayName}
          busy={change.isPending}
          pendingName={pendingNames[account.slot]}
          renameFailed={failedRename === account.slot}
          onChange={(action) => change.mutate({ action, account })}
          onRename={(name) => rename(account.slot, name)}
        />
      ))}
      {page > 0 || current?.hasMore ? (
        <div className="flex items-center justify-between">
          <Button
            aria-label={`Previous ${displayName} accounts`}
            type="button"
            variant="ghost"
            size="settings"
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
            size="settings"
            disabled={!current?.hasMore || change.isPending}
            onClick={() => showPage(page + 1)}
          >
            Next
          </Button>
        </div>
      ) : null}
      <Button
        className="mt-1 justify-self-start"
        size="settings"
        disabled={change.isPending}
        onClick={(event) => {
          change.reset();
          setNotice("");
          setSetupTrigger(event.currentTarget);
        }}
        type="button"
        variant="primary"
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

export function SettingsProviderCard({
  accountAdapter,
  ...props
}: Omit<ComponentProps<typeof CodingProviderAccessCard>, "accountAction" | "children"> &
  Pick<ProviderProps, "accountAdapter">) {
  const [expanded, setExpanded] = useState(false);
  // Kiro has one sign-in, so there are no accounts to manage.
  const managesAccounts = props.provider !== "kiro";
  return (
    <CodingProviderAccessCard
      {...props}
      accountAction={
        props.enabled && managesAccounts ? (
          <Button
            aria-label={`Manage ${props.displayName} accounts`}
            aria-expanded={expanded}
            size="settings"
            onClick={() => setExpanded(!expanded)}
            type="button"
            variant="ghost"
          >
            Manage accounts
            <span
              aria-hidden="true"
              className="mb-0.5 size-1.5 rotate-45 border-r border-b group-aria-expanded/button:mt-1.5 group-aria-expanded/button:rotate-[225deg]"
            />
          </Button>
        ) : null
      }
    >
      {props.enabled && managesAccounts && expanded ? (
        <AccountList
          accountAdapter={accountAdapter}
          displayName={props.displayName}
          provider={props.provider}
        />
      ) : null}
    </CodingProviderAccessCard>
  );
}
