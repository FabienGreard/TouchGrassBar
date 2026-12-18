import type { PanelProviderAccount } from "@touchgrass/contracts";
import { Button, ProviderCard as QuotaCard } from "@touchgrass/ui";
import { type ComponentProps, useRef, useState, type WheelEvent } from "react";
import { useQuotaDisplay } from "@/native-state/quota-display";
import type { providerAccounts } from "@/native-state/tauri-provider-accounts-adapter";

export type PanelAccountActions = Pick<typeof providerAccounts, "select">;
type CardProps = Omit<
  ComponentProps<typeof QuotaCard>,
  "accountControls" | "accountLabel" | "onWheel"
>;

function accountLabel({ slot, name }: Pick<PanelProviderAccount, "slot" | "name">) {
  return name ?? (slot === 1 ? "Default" : `Account ${slot}`);
}

function AccountCarousel({
  account,
  actions,
  card,
}: {
  account: PanelProviderAccount;
  actions: PanelAccountActions;
  card: CardProps;
}) {
  const { displayName, provider } = card.presentation;
  const [pending, setPending] = useState(false);
  const [failed, setFailed] = useState(false);
  const keyboardTarget = useRef<number | null>(null);
  const swipe = useRef({ time: 0, distance: 0, moved: false });
  const firstPosition =
    account.position - account.dots.findIndex((dot) => dot.slot === account.slot);

  async function move(slot: number, keyboard = false) {
    if (pending || slot === account.slot) return;
    keyboardTarget.current = keyboard ? slot : null;
    setPending(true);
    try {
      const saved = (await actions.select(provider, slot)) === "saved";
      if (!saved) keyboardTarget.current = null;
      setFailed(!saved);
    } catch {
      keyboardTarget.current = null;
      setFailed(true);
    } finally {
      setPending(false);
    }
  }

  function onWheel(event: WheelEvent<HTMLElement>) {
    if (event.ctrlKey || event.metaKey || Math.abs(event.deltaX) <= Math.abs(event.deltaY)) return;
    // macOS keeps sending momentum events after the fingers lift.
    const gesture = swipe.current;
    if (event.timeStamp - gesture.time > 180) {
      gesture.distance = 0;
      gesture.moved = false;
    }
    gesture.time = event.timeStamp;
    if (gesture.moved) return;
    gesture.distance += event.deltaX;
    if (Math.abs(gesture.distance) < 44) return;
    gesture.moved = true;
    void move(gesture.distance > 0 ? account.nextSlot : account.previousSlot);
  }

  return (
    <QuotaCard
      {...card}
      onWheel={onWheel}
      accountLabel={accountLabel(account)}
      accountControls={
        <div
          role="group"
          aria-label={`${displayName} accounts`}
          aria-roledescription="carousel"
          onKeyDown={(event) => {
            if (event.altKey || event.metaKey || event.ctrlKey) return;
            if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
            event.preventDefault();
            void move(event.key === "ArrowLeft" ? account.previousSlot : account.nextSlot, true);
          }}
          className="mt-0.5 -mb-3 flex justify-center"
        >
          {account.dots.map((dot, index) => {
            const active = dot.slot === account.slot;
            const label = accountLabel(dot);
            return (
              <Button
                key={dot.slot}
                ref={(button) => {
                  if (button && active && keyboardTarget.current === dot.slot) {
                    keyboardTarget.current = null;
                    button.focus({ preventScroll: true });
                  }
                }}
                tabIndex={active ? 0 : -1}
                type="button"
                size="quiet"
                variant="ghost"
                title={label}
                aria-label={`Show ${displayName} account ${firstPosition + index} of ${account.total}`}
                aria-description={label}
                aria-current={active || undefined}
                aria-disabled={pending}
                onClick={() => void move(dot.slot)}
                className="group/dot h-5 w-4 p-0 hover:bg-transparent focus-visible:ring-1"
              >
                <span
                  aria-hidden="true"
                  className={`size-[5px] rounded-full transition-colors motion-reduce:transition-none ${active ? "bg-pearl-ink/75" : "bg-pearl-ink/20 group-hover/dot:bg-pearl-ink/50"}`}
                />
              </Button>
            );
          })}
          {failed ? (
            <span role="alert" className="text-[10px] text-pearl-muted">
              Could not switch accounts.
            </span>
          ) : null}
        </div>
      }
    />
  );
}

export function ProviderCard({
  accountActions,
  ...props
}: CardProps & {
  accountActions?: PanelAccountActions | undefined;
}) {
  const quotaDisplay = useQuotaDisplay();
  const card = { quotaDisplay, ...props };
  const { account } = card.presentation;
  if (!account || (account.total === 1 && account.slot === 1 && !account.name))
    return <QuotaCard {...card} />;
  if (!accountActions || account.total < 2)
    return <QuotaCard {...card} accountLabel={accountLabel(account)} />;
  return <AccountCarousel account={account} actions={accountActions} card={card} />;
}
