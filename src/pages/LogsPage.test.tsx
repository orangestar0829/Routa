import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen } from "@testing-library/react";
import { desktopApi } from "../api/desktop";
import { LogsPage } from "./LogsPage";

vi.mock("../api/desktop", () => ({ desktopApi: { logs: vi.fn() } }));

it("labels the route in the managed log snapshot but retains the original line for inspection", async () => {
  const raw = 'time="2026-10-30T20:00:01+08:00" level=warning msg="[TCP] dial __app_x mihomo --> example.test:443 error: timeout"';
  // jsdom has no layout or scroll implementation.
  Object.defineProperty(HTMLElement.prototype, "scrollIntoView", { configurable: true, value: vi.fn() });
  vi.mocked(desktopApi.logs).mockResolvedValue({
    text: raw, routes: { __app_x: "出口节点" }, leaves: { __app_x: "出口节点" },
    unlabelled: [],
    labels_since: Date.parse("2026-10-30T20:00:00+08:00") / 1000,
  });
  render(<QueryClientProvider client={new QueryClient()}><LogsPage /></QueryClientProvider>);
  const line = await screen.findByText(/dial 出口节点/);
  expect(screen.queryByText(/__app_x/)).not.toBeInTheDocument();
  fireEvent.click(line);
  expect(await screen.findByText(raw)).toBeInTheDocument();
  Reflect.deleteProperty(HTMLElement.prototype, "scrollIntoView");
});
