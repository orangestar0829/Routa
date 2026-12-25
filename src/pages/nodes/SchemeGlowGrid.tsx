import {
  useDeferredValue,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { Button, Divider, Tag, Toast, Tooltip, Typography } from "@douyinfe/semi-ui-19";
import {
  IconArrowLeft,
  IconDeleteStroked,
  IconEdit2Stroked,
  IconExpand,
  IconRefresh,
  IconShrink,
  IconSort,
} from "@douyinfe/semi-icons";
import { useModel, useSaveSettings, useStatus, useTestDelays } from "../../api/client";
import { clearMonitorFocus, useMonitorFocus } from "../../api/monitorFocus";
import { nodeKey } from "../../lib/refs";
import { subscriptionProblem } from "../../lib/subscriptions";
import { FilterBar, FilterEmptyState } from "../../components/FilterBar";
import {
  ActionMenu,
  getWindowBodyContainer,
  PageFrame,
  type ActionMenuItem,
} from "../../components/Primitives";
import {
  AddNodeMenu,
  buildRawNodeSections,
  matchesSearch,
  NODE_CARD_GRID_STYLE,
  NODE_SECTION_BOX_STYLE,
  NodeFilterChips,
  NodeGlowCard,
  NodeSectionHeader,
  sortNodesByDelay,
  testableProxies,
  toggleMonitorMembers,
  useNodeInventory,
  type NodeModalCallbacks,
  type NodeVM,
} from "./shared";

function NodeContextMenu({
  x,
  y,
  autoFocus,
  items,
  onClose,
}: {
  x: number;
  y: number;
  autoFocus: boolean;
  items: ActionMenuItem[];
  onClose: () => void;
}) {
  const host = getWindowBodyContainer();
  const menuRef = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState<{ left: number; top: number }>({ left: x, top: y });

  useLayoutEffect(() => {
    const menu = menuRef.current;
    if (!menu) return;
    const hostRect = host.getBoundingClientRect();
    const menuRect = menu.getBoundingClientRect();
    const relX = x - hostRect.left;
    const relY = y - hostRect.top;
    const maxLeft = Math.max(8, hostRect.width - menuRect.width - 8);
    const maxTop = Math.max(8, hostRect.height - menuRect.height - 8);
    setPos({
      left: Math.max(8, Math.min(relX, maxLeft)),
      top: Math.max(8, Math.min(relY, maxTop)),
    });
    if (autoFocus) {
      const firstBtn = menu.querySelector<HTMLButtonElement>(
        'button[role="menuitem"]:not(:disabled)',
      );
      firstBtn?.focus();
    }
  }, [host, x, y, autoFocus]);

  useEffect(() => {
    const onPointerDown = (e: PointerEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        onClose();
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
        return;
      }
      if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
      const menu = menuRef.current;
      if (!menu) return;
      const btns = Array.from(
        menu.querySelectorAll<HTMLButtonElement>('button[role="menuitem"]:not(:disabled)'),
      );
      if (!btns.length) return;
      e.preventDefault();
      const idx = btns.indexOf(document.activeElement as HTMLButtonElement);
      const next =
        e.key === "ArrowDown"
          ? idx < 0
            ? 0
            : (idx + 1) % btns.length
          : idx <= 0
            ? btns.length - 1
            : idx - 1;
      btns[next]?.focus();
    };
    const onScrollOrResize = () => onClose();

    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("scroll", onScrollOrResize, true);
    window.addEventListener("resize", onScrollOrResize);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("scroll", onScrollOrResize, true);
      window.removeEventListener("resize", onScrollOrResize);
    };
  }, [onClose]);

  return createPortal(
    <div
      ref={menuRef}
      role="menu"
      style={{
        position: "absolute",
        left: pos.left,
        top: pos.top,
        zIndex: 1050,
        minWidth: 152,
        padding: 4,
        borderRadius: "var(--semi-border-radius-medium)",
        backgroundColor: "var(--semi-color-bg-2)",
        border: "1px solid var(--semi-color-border)",
        boxShadow: "var(--semi-shadow-elevated)",
        display: "flex",
        flexDirection: "column",
        pointerEvents: "auto",
      }}
      onContextMenu={(e) => e.preventDefault()}
    >
      {items.map((item, idx) => (
        <div key={item.label + idx}>
          {item.dividerBefore && <Divider margin="4px" />}
          <Button
            block
            size="small"
            theme="borderless"
            type={item.danger ? "danger" : "tertiary"}
            role="menuitem"
            disabled={item.disabled}
            style={{
              justifyContent: "flex-start",
              fontWeight: 400,
              height: 32,
              padding: "0 12px",
            }}
            onClick={() => {
              onClose();
              item.onClick();
            }}
          >
            {item.label}
          </Button>
        </div>
      ))}
    </div>,
    host,
  );
}

export function SchemeGlowGrid({
  subFilter,
  onClearSubFilter,
  ...callbacks
}: NodeModalCallbacks & {
  subFilter: string | null;
  onClearSubFilter: () => void;
}) {
  const { t, i18n } = useTranslation("nodes");
  const { data: model } = useModel();
  const { data: status } = useStatus();
  const testDelays = useTestDelays();
  const saveSettings = useSaveSettings();
  const monitorFocus = useMonitorFocus();

  const subscriptions = model?.subscriptions ?? [];
  const nodeGroups = model?.node_groups ?? [];
  const coreRunning = status?.core === "Running";

  const { allNodes, sortDelays, countFailures } = useNodeInventory({
    model,
    status,
    waiting: testDelays.waiting,
    testing: testDelays.isPending,
  });

  const [search, setSearch] = useState("");
  const deferredSearch = useDeferredValue(search);
  const [groupFilter, setGroupFilter] = useState<string>(() =>
    subFilter ? `sub:${subFilter}` : "all",
  );
  const [sortByDelay, setSortByDelay] = useState(false);
  const [openMap, setOpenMap] = useState<Record<string, boolean>>({});
  const [searchOpenMap, setSearchOpenMap] = useState<Record<string, boolean>>({});
  const [highlightKey, setHighlightKey] = useState<string | null>(null);
  const [ctxMenu, setCtxMenu] = useState<{
    x: number;
    y: number;
    autoFocus: boolean;
    node: NodeVM;
  } | null>(null);

  useEffect(() => {
    if (subFilter) {
      setGroupFilter(`sub:${subFilter}`);
    }
  }, [subFilter]);

  // Consume monitor-focus from notification click: expand section, scroll & highlight card.
  useEffect(() => {
    if (!monitorFocus || typeof monitorFocus !== "object" || !("Node" in monitorFocus)) return;
    const ref = monitorFocus.Node;
    const targetKey = nodeKey(ref);
    setSearch("");
    setGroupFilter("all");
    if (subFilter) onClearSubFilter();
    const targetSecId = "subscription_id" in ref ? `sub:${ref.subscription_id}` : "manual";
    setOpenMap((m) => ({ ...m, [targetSecId]: true }));
    setHighlightKey(targetKey);
    clearMonitorFocus();

    const scrollTimer = window.setTimeout(() => {
      const el = document.querySelector<HTMLElement>(
        `[data-node-key="${CSS.escape(targetKey)}"]`,
      );
      el?.scrollIntoView({ behavior: "smooth", block: "center" });
    }, 120);
    const clearTimer = window.setTimeout(() => setHighlightKey(null), 3500);
    return () => {
      window.clearTimeout(scrollTimer);
      window.clearTimeout(clearTimer);
    };
  }, [monitorFocus, subFilter, onClearSubFilter]);

  const hasSearch = Boolean(deferredSearch.trim());

  useEffect(() => {
    if (!hasSearch) {
      setSearchOpenMap({});
    }
  }, [hasSearch]);

  const handleToggleMonitor = async (n: NodeVM) => {
    if (!model) return;
    const nm = model.settings.node_monitor;
    const { watched, nextMembers } = toggleMonitorMembers(model, nm.members, n.ref);
    await saveSettings.mutateAsync({
      ...model.settings,
      node_monitor: { ...nm, enabled: true, members: nextMembers },
    });
    Toast.success({
      content: watched
        ? t("toast.removedFromMonitor", { name: n.name })
        : t("toast.addedToMonitor", { name: n.name }),
      duration: 1.6,
      showClose: false,
    });
  };

  const buildNodeMenuItems = (n: NodeVM): ActionMenuItem[] => {
    const isTs = n.sourceKind === "tailscale";
    return [
      {
        label: t("menu.setSystemNode"),
        onClick: () => callbacks.onSelectSystemNode(n),
      },
      {
        label: t("menu.createProxy"),
        onClick: () => callbacks.onCreateProxyFromNode(n),
      },
      {
        label: t("menu.testDelay"),
        disabled: !coreRunning || !n.canTestDelay,
        onClick: () => testDelays.mutate([n.proxy]),
      },
      {
        label: n.monitored ? t("menu.removeFromMonitor") : t("menu.addToMonitor"),
        onClick: () => void handleToggleMonitor(n),
      },
      ...(n.manual
        ? [
            {
              label: isTs ? t("menu.tailscaleSettings") : "Chain" in n.manual!.kind ? t("chain.edit") : t("menu.editNode"),
              dividerBefore: true,
              onClick: () =>
                isTs ? callbacks.onEditTailscale(n.manual!) : "Chain" in n.manual!.kind ? callbacks.onEditChain(n.manual!) : callbacks.onEditManual(n.manual!),
            },
            {
              label: t("menu.deleteNode"),
              danger: true,
              onClick: () => callbacks.onRequestDeleteNode(n.manual!),
            },
          ]
        : []),
    ];
  };

  const allRawSections = useMemo(
    () =>
      buildRawNodeSections({
        nodes: allNodes,
        nodeGroups,
        subscriptions,
        includeEmpty: true,
      }),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [allNodes, nodeGroups, subscriptions, i18n.language],
  );

  const sectionsWithMatches = useMemo(
    () =>
      allRawSections.map((sec) => {
        const matched = hasSearch
          ? sec.nodes.filter((n) => matchesSearch(n, deferredSearch, sec.name, false))
          : sec.nodes;
        return { ...sec, matched };
      }),
    [allRawSections, hasSearch, deferredSearch],
  );

  const allPillCount = useMemo(() => {
    if (!hasSearch) return allNodes.length;
    return new Set(sectionsWithMatches.flatMap((s) => s.matched.map((n) => n.key))).size;
  }, [hasSearch, allNodes.length, sectionsWithMatches]);

  const effectiveFilter = useMemo(() => {
    if (subFilter) return `sub:${subFilter}`;
    if (groupFilter === "all") return "all";
    return allRawSections.some((s) => s.id === groupFilter) ? groupFilter : "all";
  }, [subFilter, groupFilter, allRawSections]);

  const isSingleSection = effectiveFilter !== "all";

  const sections = useMemo(() => {
    const base = isSingleSection
      ? sectionsWithMatches.filter((s) => s.id === effectiveFilter)
      : sectionsWithMatches;

    return base.flatMap((sec) => {
      if (hasSearch && sec.matched.length === 0) return [];
      const shown = sortByDelay ? sortNodesByDelay(sec.matched, sortDelays) : sec.matched;
      if (isSingleSection && shown.length === 0) return [];
      const defaultOpen = sec.kind !== "sub";
      const open = isSingleSection
        ? true
        : hasSearch
          ? (searchOpenMap[sec.id] ?? true)
          : (openMap[sec.id] ?? defaultOpen);
      return [{ ...sec, nodes: shown, open, failCount: countFailures(shown) }];
    });
  }, [
    sectionsWithMatches,
    isSingleSection,
    effectiveFilter,
    hasSearch,
    sortByDelay,
    sortDelays,
    searchOpenMap,
    openMap,
    countFailures,
  ]);

  const customPills = useMemo(
    () => sectionsWithMatches.filter((s) => s.kind === "custom"),
    [sectionsWithMatches],
  );
  const sourcePills = useMemo(
    () => sectionsWithMatches.filter((s) => s.kind !== "custom"),
    [sectionsWithMatches],
  );

  const selectFilter = (id: string) => {
    const next = id !== "all" && effectiveFilter === id ? "all" : id;
    if (subFilter && next !== `sub:${subFilter}`) {
      onClearSubFilter();
    }
    setGroupFilter(next);
  };

  const toggleSectionOpen = (secId: string, curOpen: boolean) => {
    if (isSingleSection) return;
    if (hasSearch) {
      setSearchOpenMap((m) => ({ ...m, [secId]: !curOpen }));
    } else {
      setOpenMap((m) => ({ ...m, [secId]: !curOpen }));
    }
  };

  const targetProxies = useMemo(
    () => testableProxies(sections.flatMap((s) => s.nodes)),
    [sections],
  );

  const anyPending = targetProxies.some((p) => testDelays.waiting(p, status?.delays[p]));
  const anyCollapsed = !isSingleSection && sections.some((s) => !s.open);

  const activeSingleSec = isSingleSection
    ? sectionsWithMatches.find((s) => s.id === effectiveFilter)
    : undefined;
  const activeSingleSubFailed = Boolean(
    activeSingleSec?.sub && subscriptionProblem(activeSingleSec.sub, status),
  );
  const activeSingleFailCount = activeSingleSec ? countFailures(activeSingleSec.matched) : 0;

  const renderNodeCard = (n: NodeVM, scopeId: string, showSource: boolean) => (
    <NodeGlowCard
      key={`${scopeId}:${n.key}`}
      node={n}
      showSource={showSource}
      coreRunning={coreRunning}
      highlighted={highlightKey === n.key}
      onTestDelay={() => testDelays.mutate([n.proxy])}
      onTailscaleSetup={() => n.manual && callbacks.onEditTailscale(n.manual)}
      onContextMenu={(e) => {
        e.preventDefault();
        setCtxMenu({ x: e.clientX, y: e.clientY, autoFocus: false, node: n });
      }}
      onKeyDown={(e) => {
        if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) {
          e.preventDefault();
          const rect = e.currentTarget.getBoundingClientRect();
          setCtxMenu({ x: rect.right - 24, y: rect.bottom - 6, autoFocus: true, node: n });
        }
      }}
      actions={<ActionMenu label={n.name} items={buildNodeMenuItems(n)} />}
    />
  );

  return (
    <PageFrame
      title={
        <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
          {callbacks.showBackToSubs && (
            <Button
              size="small"
              icon={<IconArrowLeft size="small" />}
              onClick={callbacks.onBackToSubs}
            >
              {t("page.backToSubs")}
            </Button>
          )}
          <Typography.Title heading={3} style={{ margin: 0, lineHeight: 1.25 }}>
            {t("page.title")}
          </Typography.Title>
        </div>
      }
      extra={<AddNodeMenu {...callbacks} />}
      toolbar={
        <FilterBar
          search={search}
          onSearchChange={setSearch}
          placeholder={t("page.searchPlaceholder")}
          hasExtraActiveFilter={effectiveFilter !== "all"}
          onReset={() => {
            setSearch("");
            selectFilter("all");
          }}
          rightControls={
            <>
              <Button
                icon={<IconRefresh />}
                loading={anyPending}
                disabled={!coreRunning || targetProxies.length === 0}
                onClick={() => testDelays.mutate(targetProxies)}
              >
                {anyPending ? t("page.testing") : t("page.testDelay")}
              </Button>
              <Tooltip
                content={sortByDelay ? t("page.sortDefault") : t("page.sortByDelay")}
                position="bottom"
              >
                <span style={{ display: "inline-flex" }}>
                  <Button
                    icon={<IconSort />}
                    aria-label={sortByDelay ? t("page.sortDefault") : t("page.sortByDelay")}
                    type={sortByDelay ? "primary" : "tertiary"}
                    theme={sortByDelay ? "light" : "borderless"}
                    onClick={() => setSortByDelay((s) => !s)}
                  />
                </span>
              </Tooltip>
              <Tooltip
                position="bottomRight"
                content={
                  isSingleSection
                    ? t("page.singleGroupNoCollapse")
                    : anyCollapsed
                      ? t("page.expandAll")
                      : t("page.collapseAll")
                }
              >
                <span style={{ display: "inline-flex" }}>
                  <Button
                    icon={anyCollapsed ? <IconExpand /> : <IconShrink />}
                    aria-label={anyCollapsed ? t("page.expandAll") : t("page.collapseAll")}
                    type="tertiary"
                    disabled={isSingleSection || sections.length === 0}
                    onClick={() => {
                      const next: Record<string, boolean> = {};
                      sections.forEach((s) => {
                        next[s.id] = anyCollapsed;
                      });
                      if (hasSearch) {
                        setSearchOpenMap((prev) => ({ ...prev, ...next }));
                      } else {
                        setOpenMap((prev) => ({ ...prev, ...next }));
                      }
                    }}
                  />
                </span>
              </Tooltip>
            </>
          }
          secondRow={
            allRawSections.length > 0 ? (
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 10,
                  height: 36,
                  overflow: "hidden",
                  minWidth: 0,
                }}
              >
                <NodeFilterChips
                  effectiveFilter={effectiveFilter}
                  hasSearch={hasSearch}
                  allCount={allPillCount}
                  customPills={customPills}
                  sourcePills={sourcePills}
                  onSelect={selectFilter}
                />

                {isSingleSection &&
                  (activeSingleSec?.group ||
                    activeSingleSubFailed ||
                    activeSingleFailCount > 0) && (
                    <div
                      style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}
                    >
                      {activeSingleFailCount > 0 && (
                        <Tag size="small" color="red">
                          {t("page.failCountTag", { count: activeSingleFailCount })}
                        </Tag>
                      )}
                      {activeSingleSubFailed && (
                        <Tag size="small" color="amber">
                          {t("page.syncFailed")}
                        </Tag>
                      )}
                      {activeSingleSec?.group && (
                        <>
                          <Button
                            size="small"
                            icon={<IconEdit2Stroked size="extra-small" />}
                            onClick={() => callbacks.onEditGroup(activeSingleSec.group!)}
                          >
                            {t("menu.editGroup")}
                          </Button>
                          <Button
                            size="small"
                            theme="borderless"
                            type="danger"
                            aria-label={t("page.ariaDeleteGroup", {
                              name: activeSingleSec.group.name,
                            })}
                            icon={<IconDeleteStroked size="extra-small" />}
                            onClick={() =>
                              callbacks.onRequestDeleteGroup(activeSingleSec.group!)
                            }
                          />
                        </>
                      )}
                    </div>
                  )}
              </div>
            ) : undefined
          }
        />
      }
    >
      {sections.length === 0 ? (
        isSingleSection && !hasSearch && activeSingleSec?.group ? (
          <FilterEmptyState
            bordered={false}
            description={t("page.emptyGroup")}
            primaryAction={
              <Button
                size="small"
                onClick={() => callbacks.onEditGroup(activeSingleSec.group!)}
              >
                {t("page.addGroupMembers")}
              </Button>
            }
          />
        ) : (
          <FilterEmptyState
            bordered={false}
            description={
              allNodes.length === 0 && !isSingleSection
                ? t("page.emptyAll")
                : isSingleSection && !hasSearch
                  ? t("page.emptyGroup")
                  : t("page.emptyFiltered")
            }
            isFiltered={hasSearch || effectiveFilter !== "all"}
            clearText={t("page.clearFilters")}
            onClearFilters={() => {
              setSearch("");
              selectFilter("all");
            }}
          />
        )
      ) : isSingleSection ? (
        <section style={NODE_SECTION_BOX_STYLE}>
          <div style={NODE_CARD_GRID_STYLE}>
            {sections[0].nodes.map((n) =>
              renderNodeCard(n, sections[0].id, sections[0].kind === "custom"),
            )}
          </div>
        </section>
      ) : (
        <div style={{ display: "flex", flexDirection: "column", gap: 12, paddingBottom: 8 }}>
          {sections.map((sec) => {
            const secProxies = testableProxies(sec.nodes);
            const secPending = secProxies.some((p) =>
              testDelays.waiting(p, status?.delays[p]),
            );
            return (
              <section key={sec.id} style={NODE_SECTION_BOX_STYLE}>
                <NodeSectionHeader
                  section={sec}
                  open={sec.open}
                  coreRunning={coreRunning}
                  secPending={secPending}
                  onToggle={() => toggleSectionOpen(sec.id, sec.open)}
                  onTestGroup={(p) => testDelays.mutate(p)}
                  extraTool={
                    sec.group ? (
                      <ActionMenu
                        label={sec.name}
                        items={[
                          {
                            label: t("menu.editGroup"),
                            onClick: () => callbacks.onEditGroup(sec.group!),
                          },
                          {
                            label: t("menu.deleteGroup"),
                            danger: true,
                            dividerBefore: true,
                            onClick: () => callbacks.onRequestDeleteGroup(sec.group!),
                          },
                        ]}
                      />
                    ) : null
                  }
                />

                {sec.open && (
                  <div style={NODE_CARD_GRID_STYLE}>
                    {sec.nodes.map((n) =>
                      renderNodeCard(n, sec.id, sec.kind === "custom"),
                    )}
                  </div>
                )}
              </section>
            );
          })}
        </div>
      )}

      {ctxMenu && (
        <NodeContextMenu
          x={ctxMenu.x}
          y={ctxMenu.y}
          autoFocus={ctxMenu.autoFocus}
          items={buildNodeMenuItems(ctxMenu.node)}
          onClose={() => setCtxMenu(null)}
        />
      )}
    </PageFrame>
  );
}
