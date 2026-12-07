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
import { useLocation, useNavigate } from "react-router-dom";
import { WindowTitleBar } from "./WindowTitleBar";
import { configureRoutaToast } from "./ApplyResultSnackbar";
import { useStatus } from "../api/client";
import { clearMonitorFocus, useMonitorFocus } from "../api/monitorFocus";
import pkg from "../../package.json";

interface NavGroupDef {
  label: string;
  items: { path: string; label: string; icon: ReactNode }[];
}

const NAV_GROUPS: NavGroupDef[] = [
  {
    label: "常用",
    items: [
      { path: "/", label: "首页", icon: <IconHome size="large" /> },
      { path: "/apps", label: "应用", icon: <IconBolt size="large" /> },
      { path: "/process-routing", label: "进程分流", icon: <IconBranch size="large" /> },
      { path: "/shared-routing", label: "共享规则", icon: <IconBranch size="large" /> },
      { path: "/listeners", label: "代理", icon: <IconActivity size="large" /> },
    ],
  },
  {
    label: "资源",
    items: [
      { path: "/subscriptions", label: "订阅", icon: <IconGlobe size="large" /> },
      { path: "/nodes", label: "节点", icon: <IconServer size="large" /> },
    ],
  },
  {
    label: "观测",
    items: [
      { path: "/connections", label: "连接", icon: <IconLink size="large" /> },
      { path: "/logs", label: "日志", icon: <IconTerminal size="large" /> },
    ],
  },
];

const ALL_NAV_PATHS = [
  ...NAV_GROUPS.flatMap((g) => g.items.map((i) => i.path)),
  "/settings",
];

let lastNonDiagRoute = "/settings";

export const ROUTE_LABEL_BY_PATH: Record<string, string> = {
  "/": "首页",
  "/listeners": "代理",
  "/shared-routing": "共享规则",
  "/apps": "应用",
  "/process-routing": "进程分流",
  "/subscriptions": "订阅",
  "/nodes": "节点",
  "/connections": "连接",
  "/logs": "日志",
  "/settings": "设置",
};

export function getLastNonDiagRoute(): { path: string; label: string } {
  const cleanPath = lastNonDiagRoute.split("?")[0] || "/settings";
  return {
    path: lastNonDiagRoute,
    label: ROUTE_LABEL_BY_PATH[cleanPath] ?? "设置",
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
  const { pathname, search } = useLocation();
  const navigate = useNavigate();
  const { data: status } = useStatus();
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
      style={{ width: "100vw", height: "100vh", display: "flex", overflow: "hidden" }}
    >
      <div
        style={{
          width: "100%",
          height: "100%",
          display: "flex",
          flexDirection: "column",
          overflow: "hidden",
        }}
      >
        <WindowTitleBar />

        <div
          id="routa-window-body"
          style={{ position: "relative", flex: 1, minHeight: 0, display: "flex", overflow: "hidden" }}
        >
          <Layout hasSider style={{ flex: 1, minWidth: 0, minHeight: 0, overflow: "hidden" }}>
            <Layout.Sider style={{ height: "100%" }}>
              <nav aria-label="主导航" style={{ position: "relative", height: "100%" }}>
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
                  {NAV_GROUPS.map((group, gIdx) => (
                    <Fragment key={group.label}>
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
                            {group.label}
                          </Typography.Text>
                        </li>
                      )}

                      {group.items.map((item) => {
                        const showCoreDot = item.path === "/" && coreDown;
                        const dotTitle = coreFailed ? "内核运行异常" : "内核已停止";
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
                            text={item.label}
                            icon={iconNode}
                          />
                        );
                      })}
                    </Fragment>
                  ))}

                  <Nav.Footer style={{ width: "100%", padding: "4px 0 0", marginTop: "auto" }}>
                    <ul role="menu" className="semi-navigation-list" style={{ width: "100%" }}>
                      <Nav.Item
                        itemKey="/settings"
                        text="设置"
                        icon={<IconSetting size="large" />}
                      />
                    </ul>
                  </Nav.Footer>

                  <Nav.Footer
                    style={{
                      width: "100%",
                      padding: collapsed ? "8px 0 10px" : "8px 8px 10px 12px",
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
                      content={collapsed ? "展开侧边栏" : "收起侧边栏"}
                      position="right"
                    >
                      <span style={{ display: "inline-flex" }}>
                        <Button
                          size="small"
                          theme="borderless"
                          type="tertiary"
                          aria-label={collapsed ? "展开侧边栏" : "收起侧边栏"}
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
