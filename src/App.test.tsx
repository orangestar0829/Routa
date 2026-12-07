import { render, screen, within } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import type { DesktopState } from "./api/desktop";
import pkg from "../package.json";
import App from "./App";

vi.mock("./api/events", () => ({ useRuntimeEvents: () => {} }));
vi.mock("@tauri-apps/api/core", () => ({
  isTauri: () => false,
  invoke: vi.fn(),
}));
vi.mock("./bindings", () => ({
  commands: {
    getModel: () => new Promise(() => {}),
    getStatus: () => new Promise(() => {}),
    updateStatus: () => new Promise(() => {}),
  },
}));

const desktop: DesktopState = {
  preferences: {
    listener_id: null,
    exit_id: null,
    capture_mode: "System",
    auto_connect: false,
    close_to_tray: true,
    taskbar_status: { enabled: true, mode: "Rotate", traffic: "Values" },
    skip_app_reset_prompt: false,
  },
  connection: null,
  requested: null,
  error: null,
  core_service_available: false,
  auto_tun: null,
  tun_block_reason: null,
  taskbar_status_supported: true,
};

beforeEach(() => {
  vi.mocked(invoke).mockResolvedValue(structuredClone(desktop));
  window.location.hash = "#/";
  Object.defineProperty(window, "innerWidth", { writable: true, configurable: true, value: 1200 });
});

describe("App", () => {
  it("renders the grouped navigation items in the new AppShell", async () => {
    render(<App />);
    const nav = await screen.findByRole("navigation", { name: "主导航" });
    const labels = within(nav)
      .getAllByRole("menuitem")
      .map((b) => b.textContent);
    expect(labels).toEqual([
      "首页",
      "应用",
      "进程分流",
      "共享规则",
      "代理",
      "订阅",
      "节点",
      "连接",
      "日志",
      "设置",
    ]);
  });

  it("shows the brand lockup in titlebar and version in sidebar", async () => {
    render(<App />);
    await screen.findByRole("navigation", { name: "主导航" });
    expect(screen.getByRole("img", { name: "Routa" })).toBeInTheDocument();
    expect(screen.getByText(`v${pkg.version}`)).toBeInTheDocument();
  });

  it("marks only the current page as aria-current=page", async () => {
    window.location.hash = "#/";
    render(<App />);
    const items = within(
      await screen.findByRole("navigation", { name: "主导航" }),
    ).getAllByRole("menuitem");
    const selected = items
      .filter((b) => b.getAttribute("aria-current") === "page")
      .map((b) => b.textContent);
    expect(selected).toEqual(["首页"]);
  });

});
