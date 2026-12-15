// @vitest-environment happy-dom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";

import { MacSettings } from "./mac-settings";

afterEach(cleanup);

test("only another Mac can be removed, after confirmation, with its sync state visible", async () => {
  const account = { createdAt: 123, lastSyncedAt: null, incomplete: true };
  const manage = vi
    .fn()
    .mockResolvedValueOnce({
      kind: "list",
      macs: [
        { ...account, current: true, deviceId: "device12345", linked: true },
        { ...account, current: false, deviceId: "device67890", linked: false },
      ],
    })
    .mockResolvedValueOnce({ kind: "revoke" })
    .mockResolvedValueOnce({
      kind: "list",
      macs: [{ ...account, current: true, deviceId: "device12345", linked: true }],
    });
  render(
    <QueryClientProvider client={new QueryClient()}>
      <MacSettings manage={manage} pairingCode={null} profileId="TG-ABC234" hideCode={vi.fn()} />
    </QueryClientProvider>,
  );
  await screen.findByText(/This Mac/);
  expect(screen.getAllByText(/Incomplete/)).toHaveLength(2);
  fireEvent.click(screen.getByRole("button", { name: /Remove Mac/ }));
  expect(manage).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByRole("button", { name: "Confirm removal" }));
  await waitFor(() =>
    expect(manage).toHaveBeenCalledWith({ kind: "revoke", deviceId: "device67890" }),
  );
  await waitFor(() => expect(screen.queryByRole("button", { name: /Remove Mac/ })).toBeNull());
});
