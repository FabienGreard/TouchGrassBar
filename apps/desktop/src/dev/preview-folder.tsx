import { useQueryClient } from "@tanstack/react-query";
import type { CodingProvider } from "@touchgrass/contracts";
import { Button, Dialog, DialogContent, DialogDescription, DialogTitle } from "@touchgrass/ui";
import { useState } from "react";
import { createPreviewAccounts } from "./preview-accounts";

type Choice = { provider: CodingProvider; resolve: (accepted: boolean) => void };

export function usePreviewAccounts() {
  const queryClient = useQueryClient();
  const [choice, setChoice] = useState<Choice | null>(null);
  function newAdapter() {
    return createPreviewAccounts(
      (provider) => new Promise<boolean>((resolve) => setChoice({ provider, resolve })),
    );
  }
  const [accountAdapter, setAccountAdapter] = useState(newAdapter);
  function close(accepted: boolean) {
    choice?.resolve(accepted);
    setChoice(null);
  }
  const name = choice?.provider === "codex" ? "Codex" : "Claude";
  return {
    accountAdapter,
    resetAccounts: () => {
      queryClient.removeQueries({ queryKey: ["provider-accounts"] });
      setAccountAdapter(newAdapter());
    },
    folderDialog: choice ? (
      <Dialog
        open
        onOpenChange={(open) => {
          if (!open) close(false);
        }}
      >
        <DialogContent>
          <DialogTitle className="m-0 text-[14px] font-bold">Add {name} account</DialogTitle>
          <DialogDescription className="mt-2 text-[11px] leading-5 text-sheet-muted">
            This preview uses a sample {name} folder. The Mac app opens a folder picker for your
            signed-in account.
          </DialogDescription>
          <div className="mt-4 flex justify-end gap-2">
            <Button type="button" variant="ghost" onClick={() => close(false)}>
              Cancel
            </Button>
            <Button type="button" onClick={() => close(true)}>
              Use sample folder
            </Button>
          </div>
        </DialogContent>
      </Dialog>
    ) : null,
  };
}
