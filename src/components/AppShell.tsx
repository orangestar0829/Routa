import { cloneElement, Fragment, useEffect, useRef, useState, type ReactNode } from "react";
import { Badge, Button, Divider, Layout, Nav, Tooltip, Typography } from "@douyinfe/semi-ui-19";
import {
  IconActivity,
  IconBolt,
  IconBranch,
  IconGlobe,
  IconHome,
  IconLink,
  IconServer,
  IconSetting,
  IconSidebar,
  IconTerminal,
} from "@douyinfe/semi-icons";
import { useTranslation } from "react-i18next";
import { useLocation, useNavigate } from "react-router-dom";
import i18n, { isRtlLocale } from "../i18n";
import { useWindowFrameState, WindowResizeHandles, WindowTitleBar } from "./WindowTitleBar";
import { configureRoutaToast } from "./ApplyResultSnackbar";
import { useStatus } from "../api/client";
import { useDesktopState } from "../api/desktop";
import { clearMonitorFocus, useMonitorFocus } from "../api/monitorFocus";
import { detectDesktopPlatform, resolveDesktopCapabilities } from "../lib/processRule";
import pkg from "../../package.json";

type NavLabelKey =
  | "nav.groupCore"
  | "nav.groupResources"
  | "nav.groupMonitor"
  | "nav.overview"
  | "nav.apps"
  | "nav.processRouting"
  | "nav.sharedRouting"
  | "nav.listeners"
  | "nav.subscriptions"
  | "nav.nodes"
  | "nav.connections"
  | "nav.logs"
  | "nav.settings";

interface NavGroupDef {
  labelKey: NavLabelKey;
  items: { path: string; labelKey: NavLabelKey; icon: ReactNode }[];
}

const NAV_GROUPS: NavGroupDef[] = [
  {
    labelKey: "nav.groupCore",
    items: [
      { path: "/", labelKey: "nav.overview", icon: <IconHome size="large" /> },
      { path: "/apps", labelKey: "nav.apps", icon: <IconBolt size="large" /> },
      { path: "/process-routing", labelKey: "nav.processRouting", icon: <IconBranch size="large" /> },
      { path: "/shared-routing", labelKey: "nav.sharedRouting", icon: <IconBranch size="large" /> },
      { path: "/listeners", labelKey: "nav.listeners", icon: <IconActivity size="large" /> },
    ],
  },
  {
    labelKey: "nav.groupResources",
    items: [
      { path: "/subscriptions", labelKey: "nav.subscriptions", icon: <IconGlobe size="large" /> },
      { path: "/nodes", labelKey: "nav.nodes", icon: <IconServer size="large" /> },
    ],
  },
  {
    labelKey: "nav.groupMonitor",
    items: [
      { path: "/connections", labelKey: "nav.connections", icon: <IconLink size="large" /> },
      { path: "/logs", labelKey: "nav.logs", icon: <IconTerminal size="large" /> },
    ],
  },
];

const ALL_NAV_PATHS = [
  ...NAV_GROUPS.flatMap((g) => g.items.map((i) => i.path)),
  "/settings",
];

let lastNonDiagRoute = "/settings";

const ROUTE_LABEL_KEY_BY_PATH: Record<string, NavLabelKey> = {
  "/": "nav.overview",
  "/listeners": "nav.listeners",
  "/apps": "nav.apps",
  "/process-routing": "nav.processRouting",
  "/subscriptions": "nav.subscriptions",
  "/nodes": "nav.nodes",
  "/connections": "nav.connections",
  "/logs": "nav.logs",
  "/settings": "nav.settings",
  "/shared-routing": "nav.sharedRouting",
};

export function getLastNonDiagRoute(): { path: string; label: string } {
  const cleanPath = lastNonDiagRoute.split("?")[0] || "/settings";
  const key = ROUTE_LABEL_KEY_BY_PATH[cleanPath] ?? "nav.settings";
  return {
    path: lastNonDiagRoute,
    label: i18n.t(`common:${key}`),
  };
}

function isPathActive(path: string, current: string): boolean {
  return path === "/"
    ? current === "/"
    : current === path || current.startsWith(`${path}/`);
}

/**
 * Routes a system notification click (`monitor-focus`) to its target page.
 * A node focus stays in the store for the Nodes page to consume and highlight.
 */
export function useMonitorFocusNavigation() {
  const focus = useMonitorFocus();
  const navigate = useNavigate();
  const handled = useRef<typeof focus>(null);
  const { pathname: current } = useLocation();
  const pathname = useRef(current);
  useEffect(() => {
    pathname.current = current;
  }, [current]);
  useEffect(() => {
    if (focus === handled.current) return;
    handled.current = focus;
    if (!focus) return;
    const go = (to: string, path: string) =>
      navigate(to, { replace: pathname.current === path });
    if (typeof focus === "object") return void go("/nodes", "/nodes");
    if (focus === "Listeners") go("/listeners", "/listeners");
    else go("/settings?tab=network", "/settings");
    clearMonitorFocus();
  }, [focus, navigate]);
}

export function AppShell({ children }: { children: ReactNode }) {
  const { t } = useTranslation("common");
  const { pathname, search } = useLocation();
  const navigate = useNavigate();
  const { data: status } = useStatus();
  const { data: desktop } = useDesktopState();
  const effectiveCaps = resolveDesktopCapabilities(desktop?.capabilities);
  const processRoutingSupported = effectiveCaps?.process_routing ?? true;
  const { maximized, fullscreen, setMaximized } = useWindowFrameState();
  const needsCustomWindowFrame = detectDesktopPlatform(desktop?.platform) === "linux";
  const showCustomWindowFrame = needsCustomWindowFrame && !maximized && !fullscreen;
  useMonitorFocusNavigation();

  const core = status?.core;
  const coreDown = core !== undefined && core !== "Running" && core !== "Starting";
  const coreFailed = typeof core === "object" && core !== null && "Crashed" in core;

  const [userCollapsed, setUserCollapsed] = useState<boolean | null>(null);
  const [isNarrow, setIsNarrow] = useState(
    () => typeof window !== "undefined" && window.innerWidth < 1024,
  );
  const [isShort, setIsShort] = useState(
    () => typeof window !== "undefined" && window.innerHeight < 700,
  );
  const lastNonDiagPath = useRef<string>("/");

  useEffect(() => {
    configureRoutaToast();
  }, []);

  useEffect(() => {
    if (pathname !== "/diagnostics") {
      lastNonDiagPath.current = pathname;
      lastNonDiagRoute = `${pathname}${search}`;
    }
  }, [pathname, search]);

  useEffect(() => {
    let prevNarrow = window.innerWidth < 1024;
    const onResize = () => {
      const nextNarrow = window.innerWidth < 1024;
      setIsNarrow(nextNarrow);
      setIsShort(window.innerHeight < 700);
      if (nextNarrow !== prevNarrow) {
        setUserCollapsed(null);
        prevNarrow = nextNarrow;
      }
    };
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  const collapsed = userCollapsed !== null ? userCollapsed : isNarrow;

  const activePathname = pathname === "/diagnostics" ? lastNonDiagPath.current : pathname;
  const selectedKey = ALL_NAV_PATHS.find((p) => isPathActive(p, activePathname)) ?? "/";

  return (
    <div
      style={{
        width: "100vw",
        height: "100vh",
        display: "flex",
        overflow: "hidden",
        ...(showCustomWindowFrame ? { border: "1px solid var(--semi-color-border)" } : {}),
      }}
    >
      <WindowResizeHandles active={showCustomWindowFrame} />
      <div
        style={{
          width: "100%",
          height: "100%",
          display: "flex",
          flexDirection: "column",
          overflow: "hidden",
        }}
      >
        <WindowTitleBar
          maximized={maximized}
          fullscreen={fullscreen}
          onMaximizedChange={setMaximized}
        />

        <div
          id="routa-window-body"
          style={{ position: "relative", flex: 1, minHeight: 0, display: "flex", overflow: "hidden" }}
        >
          <Layout hasSider style={{ flex: 1, minWidth: 0, minHeight: 0, overflow: "hidden" }}>
            <Layout.Sider style={{ height: "100%" }}>
              <nav aria-label={t("nav.ariaLabel")} style={{ position: "relative", height: "100%" }}>
                <Nav
                  style={{
                    height: "100%",
                    ...(collapsed ? {} : { width: 200 }),
                  }}
                  bodyStyle={{
                    flex: 1,
                    maxHeight: "calc(100vh - 160px)",
                  }}
                  selectedKeys={[selectedKey]}
                  isCollapsed={collapsed}
                  onCollapseChange={(next) => setUserCollapsed(next)}
                  onSelect={({ itemKey }) => navigate(String(itemKey))}
                  renderWrapper={({ itemElement, props }) =>
                    cloneElement(itemElement, {
                      "aria-current": props.itemKey === selectedKey ? "page" : undefined,
                    })
                  }
                >
                  {NAV_GROUPS.map((group, gIdx) => {
                    const visibleItems = group.items.filter(
                      (item) =>
                        processRoutingSupported ||
                        (item.path !== "/apps" && item.path !== "/process-routing"),
                    );
                    if (visibleItems.length === 0) return null;
                    return (
                    <Fragment key={group.labelKey}>
                      {collapsed ? (
                        gIdx > 0 && (
                          <li role="separator" style={{ listStyle: "none", padding: "0 8px" }}>
                            <Divider margin={6} />
                          </li>
                        )
                      ) : (
                        <li
                          role="presentation"
                          style={{
                            listStyle: "none",
                            padding: gIdx === 0 ? "2px 12px 6px" : "10px 12px 6px",
                          }}
                        >
                          <Typography.Text type="tertiary" size="small" strong>
                            {t(group.labelKey)}
                          </Typography.Text>
                        </li>
                      )}

                      {visibleItems.map((item) => {
                        const showCoreDot = item.path === "/" && coreDown;
                        const dotTitle = coreFailed ? t("nav.coreCrashed") : t("nav.coreStopped");
                        const iconNode = showCoreDot ? (
                          <span title={dotTitle} style={{ display: "inline-flex" }}>
                            <Badge dot type={coreFailed ? "danger" : "warning"}>
                              {item.icon}
                            </Badge>
                          </span>
                        ) : (
                          item.icon
                        );

                        return (
                          <Nav.Item
                            key={item.path}
                            itemKey={item.path}
                            text={t(item.labelKey)}
                            icon={iconNode}
                          />
                        );
                      })}
                    </Fragment>
                    );
                  })}

                  <Nav.Footer style={{ width: "100%", padding: "4px 0 0", marginTop: "auto" }}>
                    <ul role="menu" className="semi-navigation-list" style={{ width: "100%" }}>
                      <Nav.Item
                        itemKey="/settings"
                        text={t("nav.settings")}
                        icon={<IconSetting size="large" />}
                      />
                    </ul>
                  </Nav.Footer>

                  <Nav.Footer
                    style={{
                      width: "100%",
                      paddingTop: 8,
                      paddingBottom: 10,
                      paddingInlineStart: collapsed ? 0 : 12,
                      paddingInlineEnd: collapsed ? 0 : 8,
                      marginTop: 4,
                      borderTop: "1px solid var(--semi-color-border)",
                      display: "flex",
                      alignItems: "center",
                      justifyContent: collapsed ? "center" : "space-between",
                    }}
                  >
                    {!collapsed && (
                      <Typography.Text type="tertiary" size="small" className="tabular-nums">
                        v{pkg.version}
                      </Typography.Text>
                    )}
                    <Tooltip
                      content={collapsed ? t("nav.expandSidebar") : t("nav.collapseSidebar")}
                      position={isRtlLocale(i18n.language) ? "left" : "right"}
                    >
                      <span style={{ display: "inline-flex" }}>
                        <Button
                          size="small"
                          theme="borderless"
                          type="tertiary"
                          aria-label={collapsed ? t("nav.expandSidebar") : t("nav.collapseSidebar")}
                          icon={<IconSidebar />}
                          onClick={(e) => {
                            e.currentTarget.blur();
                            setUserCollapsed(!collapsed);
                          }}
                        />
                      </span>
                    </Tooltip>
                  </Nav.Footer>
                </Nav>
              </nav>
            </Layout.Sider>

            <Layout.Content
              tagName="main"
              style={{
                flex: 1,
                minWidth: 0,
                minHeight: 0,
                padding: isNarrow || isShort ? "14px 18px" : "20px 26px",
                background: "#f4f6f9",
                display: "flex",
                flexDirection: "column",
                overflow: "hidden",
              }}
            >
              {children}
            </Layout.Content>
          </Layout>
          <div id="routa-portal-root" className="routa-portal-root" />
        </div>
      </div>
    </div>
  );
}
