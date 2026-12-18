import {
  Button,
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogTitle,
  DialogTrigger,
  Input,
} from "@touchgrass/ui";
import { useEffect, useEffectEvent, useRef, useState } from "react";

import { useCopyText } from "@/components/use-copy-text";

function CodeField({ code }: { code: string }) {
  const { copyStatus, copyText } = useCopyText(code);
  return (
    <div className="flex items-center gap-2">
      <Input
        aria-label="Pairing code"
        autoComplete="off"
        className="min-w-0 flex-1 font-mono text-[13px] tracking-wide"
        onFocus={(event) => event.currentTarget.select()}
        readOnly
        spellCheck={false}
        value={code}
      />
      <Button
        size="settings"
        aria-label="Copy pairing code"
        onClick={() => void copyText()}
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
    </div>
  );
}

export function PairingCode({
  code,
  onCreate,
  onHide,
  touchGrassId,
}: {
  code: string | null;
  onCreate: () => Promise<boolean>;
  onHide: () => void;
  touchGrassId: string;
}) {
  const [state, setState] = useState<"idle" | "creating" | "failed">("idle");
  const [container, setContainer] = useState<HTMLElement | null>(null);
  const request = useRef(0);
  const expire = useEffectEvent(onHide);
  useEffect(() => {
    if (!code) return;
    const timer = window.setTimeout(() => expire(), 5 * 60_000);
    return () => window.clearTimeout(timer);
  }, [code]);

  async function create() {
    const revision = ++request.current;
    setState("creating");
    const created = await onCreate().catch(() => false);
    if (revision === request.current) setState(created ? "idle" : "failed");
  }

  return (
    <Dialog
      open={code !== null || state !== "idle"}
      onOpenChange={(open) => {
        if (open) void create();
        else {
          request.current += 1;
          setState("idle");
          onHide();
        }
      }}
    >
      <DialogTrigger asChild>
        <Button
          size="settings"
          onClick={(event) =>
            setContainer(event.currentTarget.closest<HTMLElement>('[data-slot="native-window"]'))
          }
          type="button"
        >
          Add a computer
        </Button>
      </DialogTrigger>
      <DialogContent
        className="max-w-[380px] p-5"
        container={container}
        position={container ? "container" : "viewport"}
      >
        <DialogTitle className="m-0 text-[15px] font-semibold">Add a computer</DialogTitle>
        <DialogDescription className="mt-1 mb-4 text-[12px] leading-[18px] text-sheet-muted">
          On the new computer, select “I have a Profile” during setup. Enter this ID and code within
          five minutes. You can use the code once.
        </DialogDescription>
        <div className="mb-3 flex items-center justify-between text-[12px]">
          <span className="font-semibold">TouchGrass ID</span>
          <code className="select-text">{touchGrassId}</code>
        </div>
        <div className="grid gap-1">
          <span className="text-[12px] font-semibold">Pairing code</span>
          {state === "creating" ? (
            <p className="m-0 text-[12px]" role="status">
              Creating code…
            </p>
          ) : state === "failed" ? (
            <p className="m-0 text-[12px]" role="alert">
              Could not create a pairing code. Check your connection and try again.
            </p>
          ) : code ? (
            <CodeField key={code} code={code} />
          ) : null}
        </div>
        <div className="mt-5 flex items-center justify-between gap-2">
          <Button
            size="settings"
            disabled={state === "creating"}
            onClick={() => void create()}
            type="button"
            variant="ghost"
          >
            New code
          </Button>
          <DialogClose asChild>
            <Button size="settings" type="button">
              Done
            </Button>
          </DialogClose>
        </div>
      </DialogContent>
    </Dialog>
  );
}
