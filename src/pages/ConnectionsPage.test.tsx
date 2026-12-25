import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ConnectionInfo, RuntimeStatus } from "../bindings";
import { ApplyResultProvider } from "../components/ApplyResultSnackbar";

const { mockInvoke } = vi.hoisted(() => ({ mockInvoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ isTauri: () => false, invoke: mockInvoke }));
vi.mock("../bindings", () => ({
  commands: {
    getStatus: vi.fn(),
  },
}));

import { commands } from "../bindings";
import i18n from "../i18n";
import { ConnectionsPage } from "./ConnectionsPage";

const CONNS: ConnectionInfo[] = [
  {
    id: "c1",
    target: "api.example.test:443",
    protocol: "tcp",
    process: "C:\\Windows\\System32\\curl.exe",
    node: "香港 BGP-01",
    listener: "系统代理",
    uploaded: 1024,
    downloaded: 4096,
  },
  {
    id: "c2",
    target: "cdn.github.com:443",
    protocol: "tcp",
    process: "C:\\Program Files\\Google\\Chrome\\chrome.exe",
    node: "香港 BGP-01",
    listener: "系统代理",
    uploaded: 2048,
    downloaded: 8192,
  },
  {
    id: "c3",
    target: "update.googleapis.com:443",
    protocol: "tcp",
    process: "C:\\Program Files\\Google\\Chrome\\chrome.exe",
    node: "日本东京-02",
    listener: "系统代理",
    uploaded: 512,
    downloaded: 1024,
  },
];

function renderPage() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <ApplyResultProvider>
        <div id="routa-portal-root" />
        <ConnectionsPage />
      </ApplyResultProvider>
    </QueryClientProvider>,
  );
}

describe("ConnectionsPage filtered close behavior", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(commands.getStatus).mockResolvedValue({
      core: "Running",
      monitor: { targets: [] },
    } as unknown as RuntimeStatus);
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_connection_details") return structuredClone(CONNS);
      return null;
    });
  });

  it("closes only matched connections when filtered, keeping global close separate", async () => {
    renderPage();

    await waitFor(() => {
      expect(screen.getByText("3 个连接")).toBeInTheDocument();
    });
    expect(screen.getByRole("button", { name: "全部关闭" })).toBeInTheDocument();

    const searchInput = screen.getByPlaceholderText("搜索目标、应用或节点");
    fireEvent.change(searchInput, { target: { value: "example.test" } });

    await waitFor(() => {
      expect(screen.getByText("1 / 3 个连接")).toBeInTheDocument();
    });

    const closeMatchedBtn = screen.getByRole("button", { name: "断开匹配项 (1)" });
    expect(screen.getByRole("button", { name: "断开全部 (3)" })).toBeInTheDocument();

    fireEvent.click(closeMatchedBtn);
    await waitFor(() => {
      expect(screen.getByText("断开当前筛选出的 1 个连接？")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: "确认断开" }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("close_connection", { id: "c1" });
    });
    expect(mockInvoke).not.toHaveBeenCalledWith("close_all_connections");
    expect(mockInvoke).not.toHaveBeenCalledWith("close_connection", { id: "c2" });
    expect(mockInvoke).not.toHaveBeenCalledWith("close_connection", { id: "c3" });
  });
});

it("resolves display labels without substituting an internal alias for an unknown leaf", async () => {
  vi.mocked(commands.getStatus).mockResolvedValue({ core: "Running" } as RuntimeStatus);
  mockInvoke.mockResolvedValue([
    { ...CONNS[0], node: "落地 [香港]/家宽", route: "家用代理链：入口 → 落地 [香港]/家宽", raw_path: ["__hop"] },
    { ...CONNS[1], node: "", route: "海外 · 策略组", raw_path: ["__wrapper"] },
    { ...CONNS[2], node: "", raw_path: ["__unknown"] },
  ]);
  renderPage();
  expect(await screen.findByText("落地 [香港]/家宽")).toHaveAttribute("title", "家用代理链：入口 → 落地 [香港]/家宽");
  expect(screen.getByText("海外 · 策略组")).toBeVisible();
  expect(screen.getByText("节点未确认")).toBeVisible();
  expect(screen.queryByText(/__hop|__wrapper|__unknown/)).not.toBeInTheDocument();
  fireEvent.change(screen.getByPlaceholderText(/搜索目标/), { target: { value: "家用代理链" } });
  await waitFor(() => expect(screen.getByText("1 / 3 个连接")).toBeInTheDocument());
});

it("localizes subscription updates and unknown node labels without changing the inbound key", async () => {
  await i18n.changeLanguage("en-US");
  vi.mocked(commands.getStatus).mockResolvedValue({ core: "Running" } as RuntimeStatus);
  mockInvoke.mockResolvedValue([
    { ...CONNS[0], node: "", route: "DIRECT", listener: "__fetch__fixture", raw_path: ["DIRECT"] },
    { ...CONNS[1], node: "", raw_path: ["__unknown"] },
  ]);
  renderPage();
  try {
    expect(await screen.findByText("Subscription update")).toBeVisible();
    expect(screen.getByText("Node unconfirmed")).toBeVisible();
    expect(screen.queryByText("__fetch__fixture")).not.toBeInTheDocument();
    expect(screen.getByText(i18n.t("common:routingEditor.actionDirect"))).toBeVisible();
    const searchInput = screen.getByRole("textbox");
    fireEvent.change(searchInput, { target: { value: "Subscription update" } });
    await waitFor(() => expect(screen.queryByText("Node unconfirmed")).not.toBeInTheDocument());
  } finally {
    await i18n.changeLanguage("zh-CN");
  }
});
