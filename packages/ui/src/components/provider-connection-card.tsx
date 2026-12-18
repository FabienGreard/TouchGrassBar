import type { ComponentProps, ReactNode } from "react";

import { cn } from "#lib/utils";
import { ProviderMark } from "./provider-mark";

type ProviderConnectionCardProps = ComponentProps<"article"> & {
  action?: ReactNode;
  controls?: ReactNode;
  description?: ReactNode;
  detail?: ReactNode;
  label: ReactNode;
  provider: "claude" | "codex" | "kiro";
  status: ReactNode;
  statusTone?: "attention" | "neutral" | "ready";
};

function StatusPill({
  children,
  className,
  tone = "ready",
}: {
  children: ReactNode;
  className?: string | undefined;
  tone?: "attention" | "neutral" | "ready";
}) {
  return (
    <small
      className={cn(
        "inline-flex w-fit items-center rounded-full border px-2 py-0 text-[8px] leading-4 font-semibold whitespace-nowrap",
        tone === "ready" && "border-board-tab-active-border bg-action text-accent-foreground",
        tone === "attention" && "border-[#d7bd83] bg-[#fff4d9] text-[#664914]",
        tone === "neutral" && "border-sheet-line bg-[#e2e4eb] text-[#484c59] shadow-surface",
        className,
      )}
      data-slot="status-pill"
    >
      {children}
    </small>
  );
}

function ProviderConnectionCard({
  action,
  children,
  className,
  controls,
  description,
  detail,
  label,
  provider,
  status,
  statusTone = "ready",
  ...props
}: ProviderConnectionCardProps) {
  return (
    <article
      className={cn(
        "grid grid-cols-[auto_minmax(0,1fr)] items-start gap-x-4 gap-y-3 rounded-[12px] border border-sheet-line bg-white/42 px-5 py-4 shadow-surface",
        className,
      )}
      data-slot="provider-connection-card"
      {...props}
    >
      <span
        className={cn(
          "grid place-items-center rounded-[11px] border border-sheet-line bg-white/75",
          controls ? "size-10" : "size-11",
        )}
      >
        <ProviderMark provider={provider} size="large" />
      </span>
      <div className="flex h-full min-w-0 flex-col justify-center">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            {controls ? (
              <h2 className="m-0 text-[13px] font-medium">{label}</h2>
            ) : (
              <strong className="text-[13px]">{label}</strong>
            )}
            <StatusPill tone={statusTone} className={controls ? "text-[10px]" : undefined}>
              {status}
            </StatusPill>
          </div>
          {controls}
        </div>
        {description ? (
          <small
            className={cn(
              "mt-1.5 block w-full text-[10px] leading-4 text-sheet-muted",
              controls && "mt-0.5 text-[12px] leading-[18px]",
            )}
          >
            {description}
          </small>
        ) : null}
        {detail}
        {action == null ? null : (
          <div className="mt-auto flex items-center justify-end pt-1">{action}</div>
        )}
      </div>
      {children ? <div className="col-span-full min-w-0">{children}</div> : null}
    </article>
  );
}

export { ProviderConnectionCard };
export type { ProviderConnectionCardProps };
