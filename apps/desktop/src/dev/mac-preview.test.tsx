// @vitest-environment happy-dom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test } from "vitest";

import { DevPreviewApp } from "./dev-preview-app";

afterEach(cleanup);

function openDemo() {
  window.history.replaceState(null, "", "/?demo=macs");
  render(
    <QueryClientProvider client={new QueryClient()}>
      <DevPreviewApp />
    </QueryClientProvider>,
  );
}

test("the browser demo pairs a Mac and can forget it without using native credentials", async () => {
  openDemo();
  fireEvent.click(screen.getByRole("button", { name: "Add a Mac" }));
  const code = (await screen.findByLabelText<HTMLInputElement>("Pairing code")).value;
  fireEvent.click(screen.getByRole("button", { name: "New Mac" }));
  fireEvent.click(screen.getByRole("button", { name: "I have a Profile" }));
  fireEvent.change(screen.getByLabelText("Pairing code"), { target: { value: code } });
  fireEvent.change(screen.getByLabelText("TouchGrass ID"), { target: { value: "TG-7K4P9D" } });
  fireEvent.click(screen.getByRole("button", { name: "Add this Mac" }));
  await screen.findByText("Mac 3 (This Mac)");
  fireEvent.click(screen.getByRole("button", { name: "Forget Mac 1" }));
  fireEvent.click(screen.getByRole("button", { name: "Forget Mac" }));
  await waitFor(() => expect(screen.queryByRole("button", { name: "Forget Mac 1" })).toBeNull());
  expect(screen.getByText("Mac 2")).toBeDefined();
});

test("the demo warns before key-only recovery and shows the new key on the remaining Mac", async () => {
  openDemo();
  fireEvent.click(screen.getByRole("button", { name: "Enter Recovery Key…" }));
  const dialog = within(screen.getByRole("dialog"));
  fireEvent.change(dialog.getByLabelText("Recovery Key"), { target: { value: "demo-1" } });
  fireEvent.click(dialog.getByRole("button", { name: "Continue" }));
  expect(dialog.getByText(/Save the key for TG-7K4P9D/)).toBeDefined();
  fireEvent.click(dialog.getByRole("button", { name: "Recover Profile" }));
  await screen.findByText("Mac 3 (This Mac)");
  expect(screen.queryByRole("button", { name: /Forget Mac/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "View Recovery Key" }));
  expect(screen.getByLabelText<HTMLTextAreaElement>("Recovery Key").value).toBe("demo-2");
});
