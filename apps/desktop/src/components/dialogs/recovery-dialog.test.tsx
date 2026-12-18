// @vitest-environment happy-dom

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";

import { RecoveryDialog } from "./recovery-dialog";

afterEach(cleanup);

const key = "R".repeat(48);

function reviewAccess() {
  fireEvent.change(screen.getByLabelText("Recovery Key"), { target: { value: `  ${key}  ` } });
  fireEvent.click(screen.getByRole("button", { name: "Continue" }));
}

test("a saved key can recover the Profile without an ID after confirmation", async () => {
  const onOpenChange = vi.fn();
  const onRecover = vi.fn().mockResolvedValue(true);
  render(<RecoveryDialog onOpenChange={onOpenChange} onRecover={onRecover} open />);

  expect(document.activeElement).toBe(screen.getByLabelText("Recovery Key"));
  expect(screen.getByLabelText("Recovery Key").getAttribute("type")).toBe("password");
  expect(screen.getByText(/If you forgot your TouchGrass ID/)).toBeDefined();
  expect(screen.getByText(/older key may require/)).toBeDefined();
  reviewAccess();
  expect(onRecover).not.toHaveBeenCalled();
  expect(screen.getByRole("button", { name: "Back" })).toBe(document.activeElement);
  expect(screen.getByText(/All other computers will sign out/)).toBeDefined();
  fireEvent.click(screen.getByRole("button", { name: "Recover Profile" }));

  await waitFor(() => {
    expect(onRecover).toHaveBeenCalledWith({ recoveryKey: key, touchGrassId: "" });
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });
});

test("recovery requires explicit confirmation after the session and usage warnings", async () => {
  const onOpenChange = vi.fn();
  const onRecover = vi.fn().mockResolvedValue(true);
  render(
    <RecoveryDialog currentId="TG-234567" onOpenChange={onOpenChange} onRecover={onRecover} open />,
  );

  fireEvent.change(screen.getByLabelText(/TouchGrass ID/), {
    target: { value: "  #tg-abc234  " },
  });
  reviewAccess();
  const confirm = screen.getByRole("button", { name: "Recover Profile" });
  const description = document.getElementById(confirm.getAttribute("aria-describedby") ?? "");
  expect(description?.textContent).toContain("All other computers will sign out");
  expect(description?.textContent).toContain("pending uploads");
  expect(description?.textContent).toContain("partial");
  expect(description?.textContent).toContain("new Recovery Key");
  expect(description?.textContent).toContain("Save the key for TG-234567");
  expect(onRecover).not.toHaveBeenCalled();
  fireEvent.click(confirm);

  await waitFor(() => {
    expect(onRecover).toHaveBeenCalledWith({
      recoveryKey: key,
      touchGrassId: "TG-ABC234",
    });
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });
});

test("public information alone cannot start a request", () => {
  const onRecover = vi.fn();
  render(<RecoveryDialog onOpenChange={vi.fn()} onRecover={onRecover} open />);
  fireEvent.change(screen.getByLabelText(/TouchGrass ID/), { target: { value: "TG-234567" } });
  const proceed = screen.getByRole("button", { name: "Continue" });
  expect(proceed.hasAttribute("disabled")).toBe(true);
  expect(screen.getByText(/Without a trusted computer or the current key/)).toBeDefined();
  expect(onRecover).not.toHaveBeenCalled();
});

test("Back returns keyboard focus to the masked key without submitting", () => {
  const onRecover = vi.fn();
  render(<RecoveryDialog onOpenChange={vi.fn()} onRecover={onRecover} open />);
  reviewAccess();
  fireEvent.click(screen.getByRole("button", { name: "Back" }));
  expect(screen.getByLabelText("Recovery Key")).toBe(document.activeElement);
  expect(onRecover).not.toHaveBeenCalled();
});

test("failure announces a generic error without displaying private details", async () => {
  const onRecover = vi.fn().mockRejectedValue(new Error("private native detail"));
  render(<RecoveryDialog onOpenChange={vi.fn()} onRecover={onRecover} open />);
  reviewAccess();
  fireEvent.click(screen.getByRole("button", { name: "Recover Profile" }));

  await waitFor(() => {
    expect(screen.getByRole("alert").textContent).toContain("Check the key");
    expect(screen.getByLabelText("Recovery Key")).toBe(document.activeElement);
  });
  expect(document.body.textContent).not.toContain("private native detail");
  expect(document.body.textContent).not.toContain(key);
});

test("Escape cancels the review and clears credentials", async () => {
  const onOpenChange = vi.fn();
  const onRecover = vi.fn();
  render(<RecoveryDialog onOpenChange={onOpenChange} onRecover={onRecover} open />);
  reviewAccess();
  fireEvent.keyDown(document, { key: "Escape" });

  await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
  expect(onRecover).not.toHaveBeenCalled();
  expect((screen.getByLabelText("Recovery Key") as HTMLInputElement).value).toBe("");
});

test("the dialog cannot be dismissed while recovery is running", async () => {
  let finishRecovery: ((recovered: boolean) => void) | undefined;
  const onOpenChange = vi.fn();
  const onRecover = vi.fn(
    () =>
      new Promise<boolean>((resolve) => {
        finishRecovery = resolve;
      }),
  );
  render(<RecoveryDialog onOpenChange={onOpenChange} onRecover={onRecover} open />);
  reviewAccess();
  fireEvent.click(screen.getByRole("button", { name: "Recover Profile" }));
  await waitFor(() => expect(onRecover).toHaveBeenCalledOnce());

  fireEvent.keyDown(document, { key: "Escape" });
  const overlay = document.querySelector('[data-slot="dialog-overlay"]');
  if (!overlay) throw new Error("Recovery dialog overlay is missing");
  fireEvent.pointerDown(overlay);
  expect(onOpenChange).not.toHaveBeenCalled();

  finishRecovery?.(true);
  await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
});

test("a successful pairing never shows the recovery warning while onboarding closes", async () => {
  const onOpenChange = vi.fn();
  const onRecover = vi.fn();
  let finish: ((connected: boolean) => void) | undefined;
  const onConnect = vi.fn(
    () =>
      new Promise<boolean>((resolve) => {
        finish = resolve;
      }),
  );
  const { rerender } = render(
    <RecoveryDialog onOpenChange={onOpenChange} onRecover={onRecover} onConnect={onConnect} open />,
  );
  fireEvent.change(screen.getByLabelText("TouchGrass ID"), { target: { value: "TG-ABC234" } });
  fireEvent.change(screen.getByLabelText("Pairing code"), { target: { value: "X".repeat(24) } });
  fireEvent.click(screen.getByRole("button", { name: "Add this computer" }));
  await waitFor(() => expect(onConnect).toHaveBeenCalledOnce());
  // The refreshed native Profile is already ready while the window is still visible.
  rerender(<RecoveryDialog onOpenChange={onOpenChange} onRecover={onRecover} open />);
  expect(screen.queryByText(/All other computers will sign out/)).toBeNull();
  expect(screen.getByRole("dialog", { name: "Add this computer" })).toBeDefined();
  finish?.(true);
  await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
  expect(onRecover).not.toHaveBeenCalled();
});

test("onboarding adds a computer with a pairing code and keeps recovery separate", async () => {
  const onConnect = vi.fn().mockResolvedValue(false);
  const onRecover = vi.fn();
  render(
    <RecoveryDialog onOpenChange={vi.fn()} onRecover={onRecover} onConnect={onConnect} open />,
  );
  fireEvent.change(screen.getByLabelText("TouchGrass ID"), { target: { value: "tg-abc234" } });
  fireEvent.change(screen.getByLabelText(/Pairing code/), { target: { value: "X".repeat(24) } });
  screen.getByLabelText("TouchGrass ID").focus();
  fireEvent.click(screen.getByRole("button", { name: "Add this computer" }));
  await waitFor(() =>
    expect(screen.getByRole("status").textContent).toContain("Could not add this computer"),
  );
  expect(document.activeElement).toBe(screen.getByLabelText("Pairing code"));
  expect(document.activeElement?.getAttribute("aria-describedby")).toBe(
    screen.getByRole("status").id,
  );
  expect(onConnect).toHaveBeenCalledWith({
    pairingCode: "X".repeat(24),
    touchGrassId: "TG-ABC234",
  });
  expect(onRecover).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Use a Recovery Key" }));
  expect((screen.getByLabelText(/Recovery Key/) as HTMLInputElement).value).toBe("");
  expect(screen.getByLabelText("Recovery Key")).toBe(document.activeElement);
  reviewAccess();
  expect(screen.getByText(/All other computers will sign out/)).toBeDefined();
  expect(onRecover).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Recover Profile" }));
  await waitFor(() =>
    expect(onRecover).toHaveBeenCalledWith({ recoveryKey: key, touchGrassId: "TG-ABC234" }),
  );
});

test("a wallet failure keeps pairing open for retry without blaming the code", async () => {
  const onOpenChange = vi.fn();
  const onConnect = vi.fn().mockResolvedValueOnce("wallet-unavailable").mockResolvedValueOnce(true);
  render(
    <RecoveryDialog onOpenChange={onOpenChange} onRecover={vi.fn()} onConnect={onConnect} open />,
  );
  fireEvent.change(screen.getByLabelText("TouchGrass ID"), { target: { value: "TG-ABC234" } });
  fireEvent.change(screen.getByLabelText("Pairing code"), { target: { value: "X".repeat(24) } });
  const submit = screen.getByRole("button", { name: "Add this computer" });
  fireEvent.click(submit);
  expect((await screen.findByRole("status")).textContent).toContain("Unlock your wallet");
  expect(onOpenChange).not.toHaveBeenCalled();
  fireEvent.click(submit);
  await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
  expect(onConnect.mock.calls[1]).toEqual(onConnect.mock.calls[0]);
});
