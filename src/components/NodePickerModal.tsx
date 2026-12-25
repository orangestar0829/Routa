import { useDeferredValue, useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { useNavigate } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { Button, Input, Modal, Tag, Tooltip, Typography } from "@douyinfe/semi-ui-19";
import {
  IconCheckCircleStroked,
  IconExpand,
  IconRefresh,
  IconShrink,
  IconSort,
} from "@douyinfe/semi-icons";
import type { ExitMember, Model, NodeRef } from "../bindings";
import { useModel, useStatus, useTestDelays } from "../api/client";
import { expandMembers, nodeKey } from "../lib/refs";
import { subscriptionProblem } from "../lib/subscriptions";
import { FilterBar, FilterEmptyState } from "./FilterBar";
import { modalFixedProps } from "./Primitives";
import {
  buildRawNodeSections,
  matchesSearch,
  NODE_CARD_GRID_STYLE,
  NODE_SECTION_BOX_STYLE,
  NodeFilterChips,
  NodeGlowCard,
  NodeSectionHeader,
  sortNodesByDelay,
  testableProxies,
  useNodeInventory,
  type NodeVM,
} from "../pages/nodes/shared";

export function NodePickerModal({
  visible,
  title,
  value,
  members,
  accepts,
  currentValue,
  hintText,
  nested = false,
  onCancel,
  onPick,
}: {
  visible: boolean;
  title: string;
  value: NodeRef | null;
  members?: ExitMember[];
  accepts?: (model: Model, ref: NodeRef) => boolean;
  currentValue?: NodeRef | null;
  hintText?: string;
  nested?: boolean;
  onCancel: () => void;
  onPick: (node: NodeRef) => void;
}) {
  const { t } = useTranslation("common");
  const resolvedHint = hintText ?? t("nodePicker.defaultHint");
  const navigate = useNavigate();
  const { data: model } = useModel();
  const { data: status } = useStatus();
  const testDelays = useTestDelays();
  const { allNodes, sortDelays, countFailures } = useNodeInventory({
    model,
    status,
    waiting: testDelays.waiting,
    testing: testDelays.isPending,
  });
  const coreRunning = status?.core === "Running";

  const [search, setSearch] = useState("");
  const [quickSubUrl, setQuickSubUrl] = useState("");
  const deferredSearch = useDeferredValue(search);
  const [groupFilter, setGroupFilter] = useState<string>("all");
  const [sortByDelay, setSortByDelay] = useState(false);
  const [openMap, setOpenMap] = useState<Record<string, boolean>>({});
  const [searchOpenMap, setSearchOpenMap] = useState<Record<string, boolean>>({});

  const searchRef = useRef<HTMLInputElement>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const prevVisibleRef = useRef(false);

  useEffect(() => {
    const justOpened = visible && !prevVisibleRef.current;
    prevVisibleRef.current = visible;
    if (!justOpened) return;

    setSearch("");
    setQuickSubUrl("");
    setGroupFilter("all");
    setOpenMap({});
    setSearchOpenMap({});

    const timer = window.setTimeout(() => {
      searchRef.current?.focus();
      const container = scrollRef.current;
      const selectedEl = listRef.current?.querySelector<HTMLElement>('[aria-selected="true"]');
      if (container && selectedEl) {
        const cRect = container.getBoundingClientRect();
        const eRect = selectedEl.getBoundingClientRect();
        if (eRect.top < cRect.top + 8 || eRect.bottom > cRect.bottom - 8) {
          container.scrollTop += eRect.top - cRect.top - 16;
        }
      }
    }, 60);
    return () => window.clearTimeout(timer);
  }, [visible]);

  const hasSearch = Boolean(deferredSearch.trim());

  useEffect(() => {
    if (!hasSearch) setSearchOpenMap({});
  }, [hasSearch]);

  const candidateNodes = useMemo(() => {
    const eligible = accepts && model ? allNodes.filter((n) => accepts(model, n.ref)) : allNodes;
    if (!members || !model) return eligible;
    const allowedKeys = new Set(expandMembers(model, members).map(nodeKey));
    return eligible.filter((n) => allowedKeys.has(n.key));
  }, [members, allNodes, model, accepts]);

  const chosenKey = value ? nodeKey(value) : null;
  const curKey = currentValue ? nodeKey(currentValue) : null;

  const allRawSections = useMemo(
    () =>
      buildRawNodeSections({
        nodes: candidateNodes,
        nodeGroups: model?.node_groups ?? [],
        subscriptions: model?.subscriptions ?? [],
        includeEmpty: false,
      }),
    [candidateNodes, model],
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
    if (!hasSearch) return candidateNodes.length;
    return new Set(sectionsWithMatches.flatMap((s) => s.matched.map((n) => n.key))).size;
  }, [hasSearch, candidateNodes.length, sectionsWithMatches]);

  const effectiveFilter = useMemo(() => {
    if (groupFilter === "all") return "all";
    return allRawSections.some((s) => s.id === groupFilter) ? groupFilter : "all";
  }, [groupFilter, allRawSections]);

  const isSingleSection = effectiveFilter !== "all";
  const firstSubId = useMemo(
    () => allRawSections.find((s) => s.kind === "sub")?.id ?? null,
    [allRawSections],
  );

  const hasSelectedInCandidates = useMemo(
    () =>
      candidateNodes.some(
        (n) =>
          (chosenKey !== null && n.key === chosenKey) || (curKey !== null && n.key === curKey),
      ),
    [candidateNodes, chosenKey, curKey],
  );

  const sections = useMemo(() => {
    const base = isSingleSection
      ? sectionsWithMatches.filter((s) => s.id === effectiveFilter)
      : sectionsWithMatches;

    return base.flatMap((sec) => {
      if (hasSearch && sec.matched.length === 0) return [];
      const shown = sortByDelay ? sortNodesByDelay(sec.matched, sortDelays) : sec.matched;
      if (isSingleSection && shown.length === 0) return [];
      const hasSelectedHere = shown.some(
        (n) =>
          (chosenKey !== null && n.key === chosenKey) || (curKey !== null && n.key === curKey),
      );
      const defaultOpen =
        sec.kind !== "sub" ||
        base.length <= 2 ||
        hasSelectedHere ||
        (!hasSelectedInCandidates && sec.id === firstSubId);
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
    chosenKey,
    curKey,
    hasSelectedInCandidates,
    firstSubId,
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
    setGroupFilter(id !== "all" && effectiveFilter === id ? "all" : id);
  };

  const toggleSectionOpen = (secId: string, curOpen: boolean) => {
    if (isSingleSection) return;
    if (hasSearch) {
      setSearchOpenMap((m) => ({ ...m, [secId]: !curOpen }));
    } else {
      setOpenMap((m) => ({ ...m, [secId]: !curOpen }));
    }
  };

  const shownCount = useMemo(
    () => new Set(sections.flatMap((s) => s.nodes.map((n) => n.key))).size,
    [sections],
  );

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

  const handleCardKeyDown = (e: KeyboardEvent<HTMLElement>, ref: NodeRef) => {
    if (e.target !== e.currentTarget) return;
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      onPick(ref);
      return;
    }
    if (!["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End"].includes(e.key)) {
      return;
    }
    const container = listRef.current;
    if (!container) return;
    const cards = Array.from(container.querySelectorAll<HTMLElement>('[role="option"]'));
    const idx = cards.indexOf(e.currentTarget);
    if (idx < 0) return;

    let nextIdx = idx;
    if (e.key === "ArrowRight") nextIdx = Math.min(cards.length - 1, idx + 1);
    else if (e.key === "ArrowLeft") nextIdx = Math.max(0, idx - 1);
    else if (e.key === "Home") nextIdx = 0;
    else if (e.key === "End") nextIdx = cards.length - 1;
    else {
      const curRect = e.currentTarget.getBoundingClientRect();
      const curCenterX = curRect.left + curRect.width / 2;
      const isDown = e.key === "ArrowDown";
      const candidates = cards
        .map((el, i) => ({ el, i, rect: el.getBoundingClientRect() }))
        .filter(({ rect }) => (isDown ? rect.top > curRect.top + 4 : rect.top < curRect.top - 4));
      if (candidates.length > 0) {
        const targetRowTop = isDown
          ? Math.min(...candidates.map((c) => c.rect.top))
          : Math.max(...candidates.map((c) => c.rect.top));
        const rowCards = candidates.filter((c) => Math.abs(c.rect.top - targetRowTop) < 8);
        rowCards.sort((a, b) => {
          const ax = a.rect.left + a.rect.width / 2;
          const bx = b.rect.left + b.rect.width / 2;
          return Math.abs(ax - curCenterX) - Math.abs(bx - curCenterX);
        });
        nextIdx = rowCards[0].i;
      }
    }

    e.preventDefault();
    const target = cards[nextIdx];
    if (target) {
      target.focus();
      target.scrollIntoView({ block: "nearest", inline: "nearest" });
    }
  };

  const renderCard = (n: NodeVM, scopeId: string, showSource: boolean) => {
    const isSelected = chosenKey !== null && n.key === chosenKey;
    const isCurrent = curKey !== null && n.key === curKey;
    return (
      <NodeGlowCard
        key={`${scopeId}:${n.key}`}
        node={n}
        showSource={showSource}
        coreRunning={coreRunning}
        onTestDelay={() => testDelays.mutate([n.proxy])}
        selectable
        selected={isSelected}
        ariaSelected={isSelected}
        role="option"
        onClick={() => onPick(n.ref)}
        onKeyDown={(e) => handleCardKeyDown(e, n.ref)}
        actions={
          isSelected || isCurrent ? (
            <Tag
              size="small"
              color={isSelected ? "blue" : "grey"}
              prefixIcon={<IconCheckCircleStroked size="extra-small" />}
            >
              {isCurrent ? t("nodePicker.current") : t("nodePicker.selected")}
            </Tag>
          ) : undefined
        }
      />
    );
  };

  const fixedModal = modalFixedProps("lg", { flexBody: true });

  return (
    <Modal
      visible={visible}
      title={title}
      onCancel={onCancel}
      width={920}
      {...fixedModal}
      zIndex={nested ? 1050 : undefined}
      bodyStyle={{
        ...fixedModal.bodyStyle,
        gap: 10,
        padding: "14px 20px 16px",
      }}
      footer={
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 16,
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 12, minWidth: 0 }}>
            <Typography.Text type="secondary" size="small" className="tabular-nums">
              {t("nodePicker.candidateCount", { shown: shownCount, total: candidateNodes.length })}
            </Typography.Text>
            <Typography.Text type="tertiary" size="small">
              {resolvedHint}
            </Typography.Text>
          </div>
          <Button onClick={onCancel}>
            {t("actions.close")}
          </Button>
        </div>
      }
    >
      <div
        style={{
          display: "flex",
          flexDirection: "column",
          height: "100%",
          minHeight: 0,
          gap: 10,
        }}
      >
        <div style={{ flexShrink: 0 }}>
          <FilterBar
            inputRef={searchRef}
            search={search}
            onSearchChange={setSearch}
            placeholder={t("nodePicker.searchPlaceholder")}
            hasExtraActiveFilter={effectiveFilter !== "all"}
            onReset={() => {
              setSearch("");
              setGroupFilter("all");
            }}
            rightControls={
              <>
                <Button
                  icon={<IconRefresh />}
                  loading={anyPending}
                  disabled={!coreRunning || targetProxies.length === 0}
                  onClick={() => testDelays.mutate(targetProxies)}
                >
                  {anyPending ? t("delayBadge.testing") : t("nodePicker.testDelay")}
                </Button>
                <Tooltip content={sortByDelay ? t("nodePicker.resetSort") : t("nodePicker.sortByDelay")}>
                  <span style={{ display: "inline-flex" }}>
                    <Button
                      icon={<IconSort />}
                      aria-label={sortByDelay ? t("nodePicker.resetSort") : t("nodePicker.sortByDelay")}
                      type={sortByDelay ? "primary" : "tertiary"}
                      theme={sortByDelay ? "light" : "borderless"}
                      onClick={() => setSortByDelay((s) => !s)}
                    />
                  </span>
                </Tooltip>
                <Tooltip
                  content={
                    isSingleSection
                      ? t("nodePicker.singleSectionHint")
                      : anyCollapsed
                        ? t("nodePicker.expandAll")
                        : t("nodePicker.collapseAll")
                  }
                >
                  <span style={{ display: "inline-flex" }}>
                    <Button
                      icon={anyCollapsed ? <IconExpand /> : <IconShrink />}
                      aria-label={anyCollapsed ? t("nodePicker.expandAll") : t("nodePicker.collapseAll")}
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
                    nested={nested}
                    onSelect={selectFilter}
                  />

                  {isSingleSection && (activeSingleSubFailed || activeSingleFailCount > 0) && (
                    <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                      {activeSingleFailCount > 0 && (
                        <Tag size="small" color="red">
                          {t("nodePicker.failedCount", { count: activeSingleFailCount })}
                        </Tag>
                      )}
                      {activeSingleSubFailed && (
                        <Tag size="small" color="amber">
                          {t("nodePicker.syncFailed")}
                        </Tag>
                      )}
                    </div>
                  )}
                </div>
              ) : undefined
            }
          />
        </div>

        <div
          ref={scrollRef}
          style={{
            flex: 1,
            minHeight: 0,
            overflowY: "auto",
            paddingInlineEnd: 4,
          }}
        >
          {sections.length === 0 ? (
            hasSearch || isSingleSection ? (
              <FilterEmptyState
                bordered={false}
                description={t("nodePicker.noMatch")}
                isFiltered
                clearText={t("nodePicker.clearFilters")}
                onClearFilters={() => {
                  setSearch("");
                  setGroupFilter("all");
                }}
              />
            ) : (
              <div
                style={{
                  height: "100%",
                  display: "flex",
                  flexDirection: "column",
                  alignItems: "center",
                  justifyContent: "center",
                  gap: 10,
                }}
              >
                <div
                  style={{
                    width: "100%",
                    maxWidth: 440,
                    background: "var(--semi-color-primary-light-default)",
                    border: "1px solid var(--semi-color-primary-light-active)",
                    borderRadius: "var(--semi-border-radius-large)",
                    padding: "20px 22px",
                    display: "flex",
                    flexDirection: "column",
                    gap: 12,
                  }}
                >
                  <div>
                    <Typography.Title heading={6} style={{ margin: 0, fontSize: 15.5 }}>
                      {t("nodePicker.emptySubTitle")}
                    </Typography.Title>
                    <Typography.Text
                      type="secondary"
                      size="small"
                      style={{ display: "block", marginTop: 4 }}
                    >
                      {t("nodePicker.emptySubDesc")}
                    </Typography.Text>
                  </div>
                  <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                    <Input
                      placeholder="https://..."
                      value={quickSubUrl}
                      onChange={setQuickSubUrl}
                      onEnterPress={() => {
                        const trimmed = quickSubUrl.trim();
                        onCancel();
                        navigate(
                          `/subscriptions?add=1${trimmed ? `&url=${encodeURIComponent(trimmed)}` : ""}`,
                        );
                      }}
                      showClear
                      style={{
                        flex: 1,
                        minWidth: 0,
                        backgroundColor: "var(--semi-color-bg-0)",
                      }}
                    />
                    <Button
                      theme="solid"
                      type="primary"
                      style={{ flexShrink: 0 }}
                      onClick={() => {
                        const trimmed = quickSubUrl.trim();
                        onCancel();
                        navigate(
                          `/subscriptions?add=1${trimmed ? `&url=${encodeURIComponent(trimmed)}` : ""}`,
                        );
                      }}
                    >
                      {t("nodePicker.import")}
                    </Button>
                  </div>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 8,
                    }}
                  >
                    <Button
                      size="small"
                      theme="borderless"
                      style={{ padding: "0 4px" }}
                      onClick={() => {
                        onCancel();
                        navigate("/subscriptions");
                      }}
                    >
                      {t("nodePicker.openSubscriptions")}
                    </Button>
                    <Button
                      size="small"
                      theme="light"
                      onClick={() => {
                        onCancel();
                        navigate("/nodes");
                      }}
                    >
                      {t("nodePicker.addManualNode")}
                    </Button>
                  </div>
                </div>
              </div>
            )
          ) : (
            <div ref={listRef} role="listbox" aria-label={t("nodePicker.listAria")}>
              {isSingleSection ? (
                <section
                  style={NODE_SECTION_BOX_STYLE}
                  role="group"
                  aria-label={sections[0].name}
                >
                  <div style={NODE_CARD_GRID_STYLE}>
                    {sections[0].nodes.map((n) =>
                      renderCard(n, sections[0].id, sections[0].kind === "custom"),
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
                      <section
                        key={sec.id}
                        style={NODE_SECTION_BOX_STYLE}
                        role="group"
                        aria-label={sec.name}
                      >
                        <NodeSectionHeader
                          section={sec}
                          open={sec.open}
                          coreRunning={coreRunning}
                          secPending={secPending}
                          onToggle={() => toggleSectionOpen(sec.id, sec.open)}
                          onTestGroup={(p) => testDelays.mutate(p)}
                        />

                        {sec.open && (
                          <div style={NODE_CARD_GRID_STYLE}>
                            {sec.nodes.map((n) => renderCard(n, sec.id, sec.kind === "custom"))}
                          </div>
                        )}
                      </section>
                    );
                  })}
                </div>
              )}
            </div>
          )}
        </div>
      </div>
    </Modal>
  );
}
