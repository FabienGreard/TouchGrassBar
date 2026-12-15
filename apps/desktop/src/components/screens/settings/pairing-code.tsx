import { Button, Input } from "@touchgrass/ui";
import { useEffect, useId } from "react";

import { useCopyText } from "@/components/use-copy-text";

export function PairingCode({
  code,
  onExpire,
  onHide,
}: {
  code: string;
  onExpire: () => void;
  onHide: () => void;
}) {
  const helpId = useId();
  const { copyStatus, copyText } = useCopyText(code);
  useEffect(() => {
    const timer = window.setTimeout(onExpire, 5 * 60_000);
    return () => window.clearTimeout(timer);
  }, [code, onExpire]);

  return (
    <div className="grid gap-2 rounded-[12px] border border-sheet-line p-3 text-[10px] leading-4">
      <strong>Pairing code</strong>
      <p className="m-0 text-sheet-muted" id={helpId}>
        On the new Mac, select “I have a Profile” during setup. Enter your TouchGrass ID and this
        code within five minutes. You can use the code once.
      </p>
      <div className="flex items-center gap-1">
        <Input
          aria-describedby={helpId}
          aria-label="Pairing code"
          autoComplete="off"
          className="min-w-0 flex-1 font-mono text-[11px]"
          onFocus={(event) => event.currentTarget.select()}
          readOnly
          spellCheck={false}
          value={code}
        />
        <Button
          aria-label="Copy pairing code"
          onClick={() => void copyText()}
          size="quiet"
          type="button"
          variant="ghost"
        >
          <span aria-live="polite">
            {copyStatus === "copied"
              ? "Copied"
              : copyStatus === "unavailable"
                ? "Copy unavailable"
                : "Copy"}
          </span>
        </Button>
        <Button
          aria-label="Hide pairing code"
          onClick={onHide}
          size="quiet"
          type="button"
          variant="ghost"
        >
          Hide
        </Button>
      </div>
    </div>
  );
}
