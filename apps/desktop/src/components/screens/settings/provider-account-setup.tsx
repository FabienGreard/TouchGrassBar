import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
  Button,
  Input,
} from "@touchgrass/ui";
import type { CodingProvider } from "@touchgrass/contracts";
import { useEffect, useRef, useState } from "react";
import { validAccountName } from "./provider-account-name";
import type { ProviderAccountsAdapter } from "./provider-accounts";

type SetupStep = "signIn" | "folder";

type SetupProps = {
  adapter: ProviderAccountsAdapter;
  provider: CodingProvider;
  displayName: string;
  trigger: HTMLElement;
  onClose: () => void;
  onSaved: (name: string, step: SetupStep) => void;
};

function failureMessage(
  result: Awaited<ReturnType<ProviderAccountsAdapter["signIn"]>>,
  step: SetupStep,
  tool: string,
) {
  if (result === "busy") return "Finish or cancel the other sign-in first.";
  if (result === "missingCli") return `Install ${tool} on this computer, then try again.`;
  if (result === "timedOut") return "Sign-in timed out. Start again to open a new sign-in page.";
  if (step === "folder") return `Choose a signed-in ${tool} folder that is not already connected.`;
  return `Could not verify sign-in with ${tool}. Try again or connect an existing profile.`;
}

export function ProviderAccountSetup({
  adapter,
  provider,
  displayName,
  trigger,
  onClose,
  onSaved,
}: SetupProps) {
  const [step, setStep] = useState<SetupStep>("signIn");
  const [name, setName] = useState("");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);
  const container = trigger.closest<HTMLElement>('[data-slot="native-window"]');
  const tool = provider === "claude" ? "Claude Code" : "Codex";
  const label = name.trim();
  const valid = validAccountName(name);
  const waiting = pending && step === "signIn";
  const descriptions = {
    signIn: `Sign in to another account in your browser. ${tool} keeps your current account signed in.`,
    folder: `Choose the ${provider === "claude" ? "CLAUDE_CONFIG_DIR" : "CODEX_HOME"} folder you already use with ${tool}.`,
  };
  const titles = {
    signIn: `Add ${displayName} account`,
    folder: "Connect an existing profile",
  };
  useEffect(() => () => request.current?.abort(), []);

  function close() {
    request.current?.abort();
    onClose();
  }

  async function submit() {
    if (!valid || request.current) return;
    const controller = new AbortController();
    request.current = controller;
    setPending(true);
    setError("");
    try {
      const result =
        step === "signIn"
          ? await adapter.signIn(provider, label, controller.signal)
          : await adapter.add(provider, label);
      if (controller.signal.aborted) return;
      if (result === "saved") onSaved(label, step);
      else if (result !== "cancelled") setError(failureMessage(result, step, tool));
    } catch {
      if (!controller.signal.aborted) setError(failureMessage("unavailable", step, tool));
    } finally {
      request.current = null;
      setPending(false);
    }
  }

  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) close();
      }}
    >
      <DialogContent
        className="max-w-[432px] p-5"
        container={container}
        position={container ? "container" : "viewport"}
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          trigger.focus();
        }}
      >
        <DialogTitle className="m-0 text-[15px] font-semibold">
          {waiting ? `Waiting for ${tool}` : titles[step]}
        </DialogTitle>
        <DialogDescription className="mt-1 mb-4 text-[12px] leading-[18px] text-sheet-muted">
          {waiting
            ? `Finish signing in through ${tool} in your browser. This window will close when the account is ready.`
            : descriptions[step]}
        </DialogDescription>
        <form
          onSubmit={(event) => {
            event.preventDefault();
            void submit();
          }}
        >
          {!waiting ? (
            <label className="grid gap-1 text-[12px] font-semibold">
              Account name
              <Input
                autoFocus
                autoComplete="off"
                disabled={pending}
                placeholder="Work or Personal"
                value={name}
                maxLength={32}
                onChange={(event) => setName(event.currentTarget.value)}
              />
            </label>
          ) : null}
          {error ? (
            <p className="mt-3 mb-0 text-[12px]" role="alert">
              {error}
            </p>
          ) : null}
          <div className="mt-5 flex flex-wrap items-center justify-end gap-2">
            {!pending ? (
              <Button
                type="button"
                className="mr-auto text-[11px]"
                size="link"
                variant="link"
                onClick={() => {
                  setError("");
                  setStep(step === "folder" ? "signIn" : "folder");
                }}
              >
                {step === "folder" ? "Sign in instead" : "Connect an existing profile"}
              </Button>
            ) : null}
            <Button type="button" variant="ghost" size="settings" className="px-2" onClick={close}>
              {waiting ? "Cancel sign-in" : "Cancel"}
            </Button>
            {!waiting ? (
              <Button type="submit" size="settings" className="px-2.5" disabled={!valid || pending}>
                {step === "folder" ? "Choose folder…" : `Continue in ${tool}`}
              </Button>
            ) : null}
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
