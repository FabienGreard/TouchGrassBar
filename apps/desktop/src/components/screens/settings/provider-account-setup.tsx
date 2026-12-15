import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
  Button,
  Input,
} from "@touchgrass/ui";
import type { AccountSummary, CodingProvider } from "@touchgrass/contracts";
import { useEffect, useRef, useState } from "react";
import { validAccountName } from "./provider-account-name";
import type { ProviderAccountsAdapter } from "./provider-accounts";

type SetupStep = "choose" | "signIn" | "folder" | "rename";

type SetupProps = {
  adapter: ProviderAccountsAdapter;
  provider: CodingProvider;
  displayName: string;
  account: AccountSummary | null;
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
  if (result === "missingCli") return `Install ${tool} on this Mac, then try again.`;
  if (result === "timedOut") return "Sign-in timed out. Start again to open a new sign-in page.";
  if (step === "folder") return `Choose a signed-in ${tool} folder that is not already connected.`;
  if (step === "rename") return "Could not save this name. Try again.";
  return `Could not verify sign-in with ${tool}. Try again or connect an existing profile.`;
}

export function ProviderAccountSetup({
  adapter,
  provider,
  displayName,
  account,
  trigger,
  onClose,
  onSaved,
}: SetupProps) {
  const [step, setStep] = useState<SetupStep>(account ? "rename" : "choose");
  const [name, setName] = useState(account?.name ?? "");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  const request = useRef<AbortController | null>(null);
  const container = trigger.closest<HTMLElement>('[data-slot="native-window"]');
  const tool = provider === "claude" ? "Claude Code" : "Codex";
  const label = name.trim();
  const valid = validAccountName(name);
  const waiting = pending && step === "signIn";
  const descriptions = {
    choose: "Choose how to connect an account on this Mac.",
    signIn: `${tool} will open your browser. Use a different account. Your current sign-in stays active.`,
    folder: `Choose the ${provider === "claude" ? "CLAUDE_CONFIG_DIR" : "CODEX_HOME"} folder you already use with ${tool}.`,
    rename: "Only TouchGrassBar on this Mac uses this name.",
  };
  const titles = {
    choose: `Add ${displayName} account`,
    signIn: `Set up in ${tool}`,
    folder: "Connect an existing profile",
    rename: `Rename ${displayName} account`,
  };
  useEffect(() => () => request.current?.abort(), []);

  function close() {
    request.current?.abort();
    onClose();
  }

  async function submit() {
    if (!valid || request.current || step === "choose") return;
    const controller = new AbortController();
    request.current = controller;
    setPending(true);
    setError("");
    try {
      const result = account
        ? await adapter.rename(provider, account.slot, label)
        : step === "signIn"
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
        className="max-w-[380px] p-5"
        container={container}
        position={container ? "container" : "viewport"}
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          trigger.focus();
        }}
      >
        <DialogTitle className="m-0 text-[15px] font-bold">
          {waiting ? `Waiting for ${tool}` : titles[step]}
        </DialogTitle>
        <DialogDescription className="mt-1 mb-4 text-[11px] leading-4 text-sheet-muted">
          {waiting
            ? `Finish signing in through ${tool} in your browser. This window will close when the account is ready.`
            : descriptions[step]}
        </DialogDescription>
        {step === "choose" ? (
          <div className="grid gap-2">
            <Button
              type="button"
              variant="secondary"
              className="grid justify-start gap-1 px-3 py-3 text-left text-[12px] whitespace-normal"
              aria-label={titles.signIn}
              onClick={() => setStep("signIn")}
            >
              {titles.signIn}
              <span className="text-[11px] font-normal text-sheet-muted">
                Create a separate profile and sign in.
              </span>
            </Button>
            <Button
              type="button"
              variant="secondary"
              className="grid justify-start gap-1 px-3 py-3 text-left text-[12px] whitespace-normal"
              aria-label={titles.folder}
              onClick={() => setStep("folder")}
            >
              {titles.folder}
              <span className="text-[11px] font-normal text-sheet-muted">
                Use a signed-in folder and its local history.
              </span>
            </Button>
          </div>
        ) : null}
        <form
          onSubmit={(event) => {
            event.preventDefault();
            void submit();
          }}
        >
          {step !== "choose" && !waiting ? (
            <label className="grid gap-2 text-[11px] font-semibold">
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
            <p className="mt-3 mb-0 text-[11px]" role="alert">
              {error}
            </p>
          ) : null}
          <div className="mt-4 flex flex-wrap items-center justify-end gap-2">
            {!pending && !account && step !== "choose" ? (
              <Button
                type="button"
                className="mr-auto text-[11px]"
                variant="ghost"
                onClick={() => {
                  setError("");
                  setStep("choose");
                }}
              >
                Back
              </Button>
            ) : null}
            <Button type="button" className="text-[11px]" variant="ghost" onClick={close}>
              {waiting ? "Cancel sign-in" : "Cancel"}
            </Button>
            {step !== "choose" && !waiting ? (
              <Button type="submit" className="text-[11px]" disabled={!valid || pending}>
                {account ? "Save" : step === "folder" ? "Choose folder…" : `Continue in ${tool}`}
              </Button>
            ) : null}
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
