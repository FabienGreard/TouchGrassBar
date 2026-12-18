import type { ProviderPresentation, ProviderSnapshot, QuotaLane } from "@touchgrass/contracts";
import type { ReactNode, WheelEventHandler } from "react";

import { ProviderMark } from "./provider-mark";
import { QuotaProgress } from "./quota-progress";

type QuotaDisplay = "remaining" | "used";

type ProviderCardProps = {
  accountLabel?: string | undefined;
  accountControls?: ReactNode;
  onWheel?: WheelEventHandler<HTMLElement> | undefined;
  presentation: ProviderPresentation;
  quotaDisplay?: QuotaDisplay | undefined;
  referenceTime?: string | undefined;
  timeZone?: string | undefined;
};

function resetTimeFormatter(timeZone?: string) {
  return new Intl.DateTimeFormat("en-GB", {
    hour: "2-digit",
    hourCycle: "h23",
    minute: "2-digit",
    timeZone,
  });
}

function exactResetDate(resetAt: Date, timeZone?: string) {
  const parts = new Intl.DateTimeFormat("en-GB", {
    day: "numeric",
    hour: "2-digit",
    hourCycle: "h23",
    minute: "2-digit",
    month: "short",
    timeZone,
    weekday: "short",
  }).formatToParts(resetAt);
  const part = (type: Intl.DateTimeFormatPartTypes) =>
    parts.find((candidate) => candidate.type === type)?.value ?? "";

  return `${part("weekday")} ${part("day")} ${part("month")}, ${part("hour")}:${part("minute")}`;
}

function quotaPercentage(lane: QuotaLane | null | undefined, display: QuotaDisplay) {
  if (!lane?.allowance || lane.remaining === null || lane.remaining === undefined) return null;
  const remaining = Math.max(0, Math.min(100, (lane.remaining / lane.allowance) * 100));
  return display === "used" ? 100 - remaining : remaining;
}

function missingQuotaMessage({ presence, displayName }: ProviderPresentation) {
  if (presence === "not-detected") return { status: "Not found on this Mac" };
  if (presence === "unavailable") {
    return { status: `Could not check access to ${displayName}`, hint: "Try refreshing." };
  }
  return {
    status: "Quota unavailable",
    hint: `Check your ${displayName} sign-in, then refresh.`,
  };
}

// A weekly or monthly lane resets on a later day, so its label shows the date.
const longWindowLane = /week|month/i;

function quotaLabel(lane: QuotaLane, referenceTime?: string, timeZone?: string) {
  if (!lane.resetAt) return lane.label;

  const resetAt = new Date(lane.resetAt);
  if (Number.isNaN(resetAt.getTime())) return `${lane.label} · resets ${lane.resetAt}`;

  const referenceTimeMilliseconds = referenceTime ? new Date(referenceTime).getTime() : Date.now();
  const referenceMilliseconds = Number.isNaN(referenceTimeMilliseconds)
    ? Date.now()
    : referenceTimeMilliseconds;
  if (resetAt.getTime() <= referenceMilliseconds) {
    const reset = longWindowLane.test(lane.label)
      ? exactResetDate(resetAt, timeZone)
      : resetTimeFormatter(timeZone).format(resetAt);
    return `${lane.label} · reset ${reset}`;
  }

  const remainingMilliseconds = resetAt.getTime() - referenceMilliseconds;
  const totalMinutes = Math.floor(remainingMilliseconds / 60_000);
  const totalHours = Math.floor(totalMinutes / 60);
  const days = Math.floor(totalHours / 24);
  const hoursLeft = totalHours % 24;
  const minutesLeft = totalMinutes % 60;
  const timeLeft =
    days > 0
      ? `${days}d ${hoursLeft}h`
      : totalHours > 0
        ? `${totalHours}h ${minutesLeft}m`
        : `${minutesLeft}m`;

  const time = resetTimeFormatter(timeZone).format(resetAt);
  if (!longWindowLane.test(lane.label)) return `${lane.label} · resets ${time}`;

  const exactReset = exactResetDate(resetAt, timeZone);
  return `${lane.label} · ${timeLeft} left · ${exactReset}`;
}

function quotaAriaLabel(label: string, percentage: number | null, display: QuotaDisplay) {
  return `${label} quota ${
    percentage === null
      ? "unavailable"
      : `${Math.round(percentage)} percent ${display === "used" ? "used" : "remaining"}`
  }`;
}

function orderedQuotaLanes(provider: ProviderSnapshot) {
  if (provider.availability === "unavailable") return provider.quotaLanes;
  const weeklyLane = provider.quotaLanes.find((lane) => /week/i.test(lane.label));
  if (!weeklyLane) return provider.quotaLanes;
  return [weeklyLane, ...provider.quotaLanes.filter((lane) => lane !== weeklyLane)];
}

function ProviderQuotaLane({
  lane,
  provider,
  quotaDisplay,
  referenceTime,
  timeZone,
}: {
  lane: QuotaLane;
  provider: ProviderSnapshot["provider"];
  quotaDisplay: QuotaDisplay;
  referenceTime?: string | undefined;
  timeZone?: string | undefined;
}) {
  const percentage = quotaPercentage(lane, quotaDisplay);
  const label = quotaLabel(lane, referenceTime, timeZone);

  return (
    <div
      className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] items-center gap-x-2 gap-y-1 pt-2.5"
      data-slot="provider-quota-lane"
    >
      <small
        title={label}
        className="truncate text-[8px] text-pearl-muted contrast-more:text-pearl-ink"
      >
        {label}
      </small>
      <strong className={percentage === null ? "text-[9px] text-usage-unavailable" : "text-[9px]"}>
        {percentage === null ? "—" : `${Math.round(percentage)}%`}
      </strong>
      <div className="col-span-2">
        <QuotaProgress
          aria-label={quotaAriaLabel(lane.label, percentage, quotaDisplay)}
          provider={provider}
          size="secondary"
          value={percentage}
        />
      </div>
    </div>
  );
}

function ProviderCard({
  presentation,
  quotaDisplay = "remaining",
  referenceTime,
  timeZone,
  accountControls,
  accountLabel,
  onWheel,
}: ProviderCardProps) {
  const { displayName: label, quota: provider } = presentation;
  const hasCachedQuotaOrObservedUsage =
    provider.availability !== "unavailable" ||
    [presentation.usage.today, presentation.usage.sevenDays, presentation.usage.thirtyDays].some(
      (usage) => usage.availability !== "unavailable",
    );
  const loading = presentation.usage.scanStatus === "indexing" && !hasCachedQuotaOrObservedUsage;
  const lanes = orderedQuotaLanes(provider);
  const primaryLane = lanes[0] ?? null;
  const showMeter = primaryLane !== null || loading;
  const message = showMeter ? null : missingQuotaMessage(presentation);
  const secondaryLanes = lanes.slice(1);
  const percentage = quotaPercentage(primaryLane, quotaDisplay);

  // Only the header and primary meter need space before the first reading.
  return (
    <section
      onWheel={onWheel}
      aria-busy={loading || undefined}
      aria-labelledby={`${provider.provider}-heading`}
      className={`border-b border-pearl-line bg-provider-row px-4 pt-[15px] contrast-more:border-pearl-ink contrast-more:bg-pearl-highlight ${accountControls ? "pb-[3px]" : "pb-[15px]"} ${
        loading && !accountControls ? "pointer-events-none" : ""
      }`}
      data-provider-availability={provider.availability}
      data-provider-presence={presentation.presence}
    >
      {loading ? <span className="sr-only">Refreshing {label}…</span> : null}
      <header className="grid h-[37px] grid-cols-[auto_minmax(0,1fr)_64px] items-center gap-2.5">
        <span className="grid h-[29px] w-[29px] place-items-center overflow-hidden rounded-[7px] border border-input bg-pearl-control shadow-control contrast-more:border-pearl-ink">
          <ProviderMark provider={provider.provider} />
        </span>
        <div className="flex min-w-0 flex-col gap-0.5">
          <div className="flex min-w-0 items-center gap-1.5">
            <strong className="text-[13px]" id={`${provider.provider}-heading`}>
              {label}
            </strong>
            {accountLabel ? (
              <span
                aria-live="polite"
                className="truncate text-[11px] text-pearl-muted contrast-more:text-pearl-ink"
                title={accountLabel}
              >
                <span aria-hidden="true">· </span>
                <span>{accountLabel}</span>
              </span>
            ) : null}
          </div>
          <small className="truncate text-[10px] text-pearl-muted contrast-more:text-pearl-ink">
            {primaryLane
              ? quotaLabel(primaryLane, referenceTime, timeZone)
              : (message?.status ?? "Checking quota…")}
          </small>
        </div>
        {showMeter && (
          <strong
            aria-label={quotaAriaLabel(label, percentage, quotaDisplay)}
            className="text-right text-[21px] tabular-nums data-[empty=true]:text-usage-unavailable"
            data-empty={percentage === null}
          >
            {percentage === null ? "—" : `${Math.round(percentage)}%`}
          </strong>
        )}
      </header>

      <div className="grid h-[17px] content-end">
        {showMeter ? (
          <QuotaProgress
            aria-label={quotaAriaLabel(label, percentage, quotaDisplay)}
            provider={provider.provider}
            value={percentage}
          />
        ) : message?.hint ? (
          <small className="truncate text-[10px] leading-3 text-pearl-muted contrast-more:text-pearl-ink">
            {message.hint}
          </small>
        ) : null}
      </div>
      {secondaryLanes.map((lane) => (
        <ProviderQuotaLane
          key={lane.label}
          lane={lane}
          provider={provider.provider}
          quotaDisplay={quotaDisplay}
          referenceTime={referenceTime}
          timeZone={timeZone}
        />
      ))}
      {accountControls}
    </section>
  );
}

export { ProviderCard };
export type { QuotaDisplay };
