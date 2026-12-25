import { render, screen, within } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import type { DesktopState } from "./api/desktop";
import pkg from "../package.json";
import { syncResolvedLanguage } from "./i18n";
import { setDetectedGuardSupport, setDetectedPlatform } from "./lib/processRule";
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
  platform: "windows",
  capabilities: {
    process_routing: true,
    tun: true,
    guard: true,
    taskbar_status: true,
    tray_available: true,
    app_translocated: false,
  },
  preferences: {
    listener_id: null,
    exit_id: null,
    capture_mode: "System",
    close_to_tray: true,
    taskbar_status: { enabled: true, mode: "Rotate", traffic: "Values" },
    skip_app_reset_prompt: false,
    language: "Auto",
  },
  resolved_language: "ZhCn",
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

  it("hides Windows window buttons and keeps physical 78px traffic-light paddingLeft on macOS even in RTL Arabic", async () => {
    try {
      vi.mocked(invoke).mockResolvedValue({
        ...structuredClone(desktop),
        platform: "macos",
        resolved_language: "Ar",
        capabilities: {
          ...desktop.capabilities,
          guard: false,
          taskbar_status: false,
        },
      });
      render(<App />);
      const header = await screen.findByRole("banner");
      await vi.waitFor(() => {
        expect(header).toHaveStyle({ paddingLeft: "78px" });
      });
      expect(screen.queryByLabelText("إغلاق")).toBeNull();
      expect(screen.queryByLabelText("关闭窗口")).toBeNull();
    } finally {
      await syncResolvedLanguage("ZhCn");
      setDetectedPlatform(undefined);
      setDetectedGuardSupport(undefined);
    }
  });
});
