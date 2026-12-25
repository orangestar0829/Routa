import { type CSSProperties, useDeferredValue, useEffect, useMemo, useRef, useState } from "react";
import {
  Button,
  Card,
  Checkbox,
  Divider,
  Empty,
  Input,
  Popover,
  Tag,
  Toast,
  Tooltip,
  Typography,
} from "@douyinfe/semi-ui-19";
import {
  IconArrowDown,
  IconArrowUp,
  IconChevronDown,
  IconChevronLeft,
  IconChevronRight,
  IconClose,
  IconSearch,
} from "@douyinfe/semi-icons";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { isRtlLocale } from "../i18n";
import { desktopApi } from "../api/desktop";
import { errorMessage, useStatus } from "../api/client";
import { createConnectionSampler, type LiveConnection } from "../lib/connections";
import { formatBytes, formatRate } from "../lib/format";
import { getWindowBodyContainer, InlineAlert, PageFrame } from "../components/Primitives";
import { useApplyResult } from "../components/ApplyResultSnackbar";

function appNameOf(processPath: string, unknownAppLabel: string): { key: string; name: string } {
  const clean = processPath.trim();
  return {
    key: clean.replace(/\\/g, "/").toLowerCase(),
    name: clean.split(/[\\/]/).pop() || unknownAppLabel,
  };
}

function ConnectionRow({
  row,
  grouped,
  onClose,
}: {
  row: LiveConnection;
  grouped: boolean;
  onClose: () => void;
}) {
  const { t } = useTranslation(["connections", "common"]);
  const routeLabel = row.route
    ? !row.node && row.route === "DIRECT" ? t("common:routingEditor.actionDirect")
      : !row.node && row.route === "REJECT" ? t("common:routingEditor.actionReject") : row.route
    : undefined;
  const listenerLabel = row.listener.startsWith("__fetch__") ? t("subscriptionUpdate") : row.listener;
  const nodeLabel = row.node
    ? row.node === "DIRECT" && !row.raw_path ? t("common:routingEditor.actionDirect") : row.node
    : undefined;
  return (
    <tr style={{ borderBottom: "1px solid var(--semi-color-border)", fontSize: 13 }}>
      <td style={{ padding: grouped ? "9px 14px 9px 32px" : "9px 14px", overflow: "hidden" }}>
        {!grouped && (
          <Typography.Text
            strong
            size="small"
            ellipsis={{ showTooltip: false }}
            style={{ display: "block", color: "var(--semi-color-text-1)", marginBottom: 2 }}
          >
            {appNameOf(row.process, t("unknownApp")).name}
          </Typography.Text>
        )}
        <Typography.Text
          ellipsis={{ showTooltip: false }}
          title={row.target}
          style={{ display: "block", fontSize: 13 }}
        >
          {row.target}
        </Typography.Text>
      </td>
      <td style={{ padding: "9px 8px" }}>
        <Tag size="small" color="grey">
          {row.protocol}
        </Tag>
      </td>
      <td style={{ padding: "9px 10px", overflow: "hidden" }}>
        <Typography.Text
          ellipsis={{ showTooltip: false }}
          style={{ display: "block", fontSize: 12.5 }}
        >
          <span title={row.route ? routeLabel : nodeLabel}>{nodeLabel ?? routeLabel ?? t("unknownNode")}</span>
        </Typography.Text>
        <Typography.Text
          type="tertiary"
          size="small"
          ellipsis={{ showTooltip: false }}
          title={listenerLabel}
          style={{ display: "block", fontSize: 11 }}
        >
          {listenerLabel}
        </Typography.Text>
      </td>
      <td
        className="tabular-nums"
        style={{ padding: "9px 12px", textAlign: "end", whiteSpace: "nowrap" }}
      >
        <div style={{ fontWeight: 500 }}>{formatRate(row.uploadRate ?? 0)}</div>
        <Typography.Text type="tertiary" size="small" style={{ fontSize: 11 }}>
          {t("total", { value: formatBytes(row.uploaded) })}
        </Typography.Text>
      </td>
      <td
        className="tabular-nums"
        style={{ padding: "9px 12px", textAlign: "end", whiteSpace: "nowrap" }}
      >
        <div style={{ fontWeight: 500 }}>{formatRate(row.downloadRate ?? 0)}</div>
        <Typography.Text type="tertiary" size="small" style={{ fontSize: 11 }}>
          {t("total", { value: formatBytes(row.downloaded) })}
        </Typography.Text>
      </td>
      <td style={{ padding: "9px 10px", textAlign: "end" }}>
        <Tooltip content={t("closeOneTooltip")}>
          <span style={{ display: "inline-flex" }}>
            <Button
              size="small"
              theme="borderless"
              type="danger"
              aria-label={t("closeOneAria", { target: row.target })}
              icon={<IconClose size="small" />}
              onClick={onClose}
            />
          </span>
        </Tooltip>
      </td>
    </tr>
  );
}

function FragmentGroup({
  group,
  open,
  sumUpRate,
  sumDownRate,
  sumUp,
  sumDown,
  onToggle,
  onCloseRow,
}: {
  group: { key: string; name: string; rows: LiveConnection[] };
  open: boolean;
  sumUpRate: number;
  sumDownRate: number;
  sumUp: number;
  sumDown: number;
  onToggle: () => void;
  onCloseRow: (id: string) => void;
}) {
  const { t, i18n } = useTranslation(["connections", "common"]);
  const rtl = isRtlLocale(i18n.language);
  return (
    <>
      <tr
        role="button"
        tabIndex={0}
        aria-expanded={open}
        aria-label={
          open
            ? t("groupAriaCollapse", { name: group.name, count: group.rows.length })
            : t("groupAriaExpand", { name: group.name, count: group.rows.length })
        }
        onClick={onToggle}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            onToggle();
          }
        }}
        style={{
          background: "var(--semi-color-fill-0)",
          borderBottom: "1px solid var(--semi-color-border)",
          cursor: "pointer",
        }}
      >
        <td colSpan={3} style={{ padding: "10px 14px" }}>
          <div style={{ display: "flex", alignItems: "center", gap: 6, minWidth: 0 }}>
            {open ? (
              <IconChevronDown size="small" />
            ) : rtl ? (
              <IconChevronLeft size="small" />
            ) : (
              <IconChevronRight size="small" />
            )}
            <Typography.Text strong ellipsis={{ showTooltip: false }}>
              {group.name}
            </Typography.Text>
            <Typography.Text type="tertiary" size="small" style={{ flexShrink: 0 }}>
              {t("count", { count: group.rows.length })}
            </Typography.Text>
          </div>
        </td>
        <td
          className="tabular-nums"
          style={{ padding: "8px 12px", textAlign: "end", whiteSpace: "nowrap" }}
        >
          <div style={{ fontSize: 13, fontWeight: 500 }}>{formatRate(sumUpRate)}</div>
          <Typography.Text type="tertiary" size="small" style={{ fontSize: 11 }}>
            {t("total", { value: formatBytes(sumUp) })}
          </Typography.Text>
        </td>
        <td
          className="tabular-nums"
          style={{ padding: "8px 12px", textAlign: "end", whiteSpace: "nowrap" }}
        >
          <div style={{ fontSize: 13, fontWeight: 500 }}>{formatRate(sumDownRate)}</div>
          <Typography.Text type="tertiary" size="small" style={{ fontSize: 11 }}>
            {t("total", { value: formatBytes(sumDown) })}
          </Typography.Text>
        </td>
        <td />
      </tr>
      {open &&
        group.rows.map((row) => (
          <ConnectionRow key={row.id} row={row} grouped onClose={() => onCloseRow(row.id)} />
        ))}
    </>
  );
}

type SortKey = "down" | "up" | null;

const stickyHeaderCellStyle: CSSProperties = {
  position: "sticky",
  top: 0,
  zIndex: 2,
  backgroundColor: "var(--semi-color-bg-0)",
  backgroundImage: "linear-gradient(var(--semi-color-fill-0), var(--semi-color-fill-0))",
  boxShadow: "inset 0 -1px 0 var(--semi-color-border)",
};

export function ConnectionsPage() {
  const { t, i18n } = useTranslation(["connections", "common"]);
  const rtl = isRtlLocale(i18n.language);
  const qc = useQueryClient();
  const { showError } = useApplyResult();
  const { data: status } = useStatus();
  const coreRunning = status?.core === "Running";
  const sampler = useRef(createConnectionSampler());
  const [search, setSearch] = useState("");
  const deferredSearch = useDeferredValue(search);
  const [grouped, setGrouped] = useState(true);
  const [collapsed, setCollapsed] = useState<Set<string>>(() => new Set());
  const [sortKey, setSortKey] = useState<SortKey>(null);
  const [sortDesc, setSortDesc] = useState(true);
  const [confirmCloseAll, setConfirmCloseAll] = useState(false);
  const [confirmCloseFiltered, setConfirmCloseFiltered] = useState(false);

  useEffect(() => {
    if (!coreRunning) {
      sampler.current.reset();
    }
  }, [coreRunning]);

  const query = useQuery({
    queryKey: ["connections", "live"],
    queryFn: async () => {
      try {
        return sampler.current.sample(await desktopApi.connections(), performance.now());
      } catch (error) {
        sampler.current.reset();
        throw error;
      }
    },
    enabled: coreRunning,
    retry: 1,
    retryDelay: 300,
    placeholderData: (prev) => prev,
    refetchInterval: 2000,
  });

  const rows = coreRunning ? (query.data ?? []) : [];

  const handleCloseOne = async (id: string) => {
    try {
      await desktopApi.closeConnection(id);
      Toast.info({ content: t("toast.closedOne"), duration: 1.4, showClose: false });
      void qc.invalidateQueries({ queryKey: ["connections"] });
    } catch (e) {
      showError(errorMessage(e));
    }
  };

  const handleCloseAll = async () => {
    try {
      await desktopApi.closeAllConnections();
      Toast.success({ content: t("toast.closedAll"), duration: 1.5, showClose: false });
      void qc.invalidateQueries({ queryKey: ["connections"] });
    } catch (e) {
      showError(errorMessage(e));
    }
  };

  const handleCloseFiltered = async (targets: LiveConnection[]) => {
    if (!targets.length) return;
    const results = await Promise.allSettled(
      targets.map((r) => desktopApi.closeConnection(r.id)),
    );
    const failed = results.filter((r) => r.status === "rejected");
    const succeeded = results.length - failed.length;
    void qc.invalidateQueries({ queryKey: ["connections"] });
    if (failed.length === 0) {
      Toast.success({
        content: t("toast.closedFiltered", { count: succeeded }),
        duration: 1.6,
        showClose: false,
      });
    } else if (succeeded > 0) {
      Toast.warning({
        content: t("toast.closedFilteredPartial", { succeeded, failed: failed.length }),
        duration: 2.2,
      });
    } else {
      const firstErr = failed[0] as PromiseRejectedResult;
      showError(errorMessage(firstErr.reason));
    }
  };

  const toggleSort = (key: "down" | "up") => {
    if (sortKey !== key) {
      setSortKey(key);
      setSortDesc(true);
    } else if (sortDesc) {
      setSortDesc(false);
    } else {
      setSortKey(null);
    }
  };

  const filtered = useMemo(() => {
    const q = deferredSearch.trim().toLowerCase();
    const directLabel = t("common:routingEditor.actionDirect");
    const base = !q
      ? rows
      : rows.filter((c) => {
          const routeLabel = !c.node && c.route === "DIRECT" ? directLabel
            : !c.node && c.route === "REJECT" ? t("common:routingEditor.actionReject") : c.route ?? "";
          const displayNode = c.node === "DIRECT" && !c.raw_path ? directLabel : c.node;
          const listenerLabel = c.listener.startsWith("__fetch__") ? t("subscriptionUpdate") : c.listener;
          return `${c.target} ${c.process} ${displayNode} ${c.node} ${routeLabel} ${c.route ?? ""} ${listenerLabel} ${c.listener} ${c.protocol}`
            .toLowerCase()
            .includes(q);
        });
    if (!sortKey) return base;
    return [...base].sort((a, b) => {
      const av = (sortKey === "down" ? a.downloadRate : a.uploadRate) ?? 0;
      const bv = (sortKey === "down" ? b.downloadRate : b.uploadRate) ?? 0;
      return sortDesc ? bv - av : av - bv;
    });
  }, [rows, deferredSearch, sortKey, sortDesc, t]);

  const isFiltered = Boolean(deferredSearch.trim()) && filtered.length !== rows.length;
  const unmatchedCount = Math.max(0, rows.length - filtered.length);

  useEffect(() => {
    setConfirmCloseAll(false);
    setConfirmCloseFiltered(false);
  }, [isFiltered]);

  const groups = useMemo(() => {
    const unknownAppLabel = t("unknownApp");
    const map = new Map<string, { key: string; name: string; rows: LiveConnection[] }>();
    for (const row of filtered) {
      const app = appNameOf(row.process, unknownAppLabel);
      const g = map.get(app.key) ?? { key: app.key, name: app.name, rows: [] };
      g.rows.push(row);
      map.set(app.key, g);
    }
    const list = Array.from(map.values());
    if (!sortKey) return list;
    return list.sort((a, b) => {
      const av = a.rows.reduce(
        (s, r) => s + ((sortKey === "down" ? r.downloadRate : r.uploadRate) ?? 0),
        0,
      );
      const bv = b.rows.reduce(
        (s, r) => s + ((sortKey === "down" ? r.downloadRate : r.uploadRate) ?? 0),
        0,
      );
      return sortDesc ? bv - av : av - bv;
    });
  }, [filtered, sortKey, sortDesc, t]);

  const toggleGroup = (key: string) => {
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  };

  return (
    <PageFrame title={t("title")} scrollable={false}>
      <Card
        bordered
        bodyStyle={{ padding: 0, display: "flex", flexDirection: "column", height: "100%" }}
        style={{
          flex: 1,
          minHeight: 0,
          borderRadius: "var(--semi-border-radius-large)",
          overflow: "hidden",
          display: "flex",
          flexDirection: "column",
        }}
      >
        {coreRunning && query.isError && (
          <div style={{ padding: "10px 16px 0", flexShrink: 0 }}>
            <InlineAlert
              type="danger"
              description={t("fetchError", { error: errorMessage(query.error) })}
              action={
                <Button size="small" onClick={() => void query.refetch()}>
                  {t("retry")}
                </Button>
              }
            />
          </div>
        )}
        <div
          style={{
            padding: "12px 16px",
            borderBottom: "1px solid var(--semi-color-border)",
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 12,
            flexWrap: "wrap",
            flexShrink: 0,
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            <Typography.Text strong>{t("currentConnections")}</Typography.Text>
            <Tag size="small" color="grey" className="tabular-nums">
              {isFiltered
                ? t("countFiltered", { filtered: filtered.length, total: rows.length })
                : t("count", { count: rows.length })}
            </Tag>
          </div>

          <div style={{ display: "flex", alignItems: "center", gap: 12, flexWrap: "wrap" }}>
            <Input
              prefix={<IconSearch />}
              placeholder={t("searchPlaceholder")}
              value={search}
              onChange={setSearch}
              showClear
              composition
              style={{ width: 210 }}
            />
            <Checkbox checked={grouped} onChange={(e) => setGrouped(Boolean(e.target.checked))}>
              {t("groupByApp")}
            </Checkbox>

            <Divider layout="vertical" style={{ height: 18, margin: "0 4px" }} />

            {isFiltered ? (
              <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                <Popover
                  visible={confirmCloseFiltered}
                  onVisibleChange={setConfirmCloseFiltered}
                  trigger="click"
                  position={rtl ? "bottomLeft" : "bottomRight"}
                  getPopupContainer={getWindowBodyContainer}
                  content={
                    <div
                      style={{
                        width: 264,
                        padding: 12,
                        display: "flex",
                        flexDirection: "column",
                        gap: 10,
                      }}
                    >
                      <Typography.Text strong style={{ fontSize: 13 }}>
                        {t("confirmCloseFiltered.title", { count: filtered.length })}
                      </Typography.Text>
                      <Typography.Text type="secondary" size="small" style={{ lineHeight: 1.45 }}>
                        {t("confirmCloseFiltered.desc", { unmatched: unmatchedCount })}
                      </Typography.Text>
                      <div style={{ display: "flex", justifyContent: "flex-end", gap: 6 }}>
                        <Button size="small" onClick={() => setConfirmCloseFiltered(false)}>
                          {t("cancel")}
                        </Button>
                        <Button
                          size="small"
                          theme="solid"
                          type="danger"
                          onClick={() => {
                            const snapshot = [...filtered];
                            setConfirmCloseFiltered(false);
                            void handleCloseFiltered(snapshot);
                          }}
                        >
                          {t("confirmCloseFiltered.confirm")}
                        </Button>
                      </div>
                    </div>
                  }
                >
                  <span style={{ display: "inline-flex" }}>
                    <Button
                      size="small"
                      type="danger"
                      theme="light"
                      disabled={!filtered.length}
                    >
                      {t("closeFilteredBtn", { count: filtered.length })}
                    </Button>
                  </span>
                </Popover>

                <Popover
                  visible={confirmCloseAll}
                  onVisibleChange={setConfirmCloseAll}
                  trigger="click"
                  position={rtl ? "bottomLeft" : "bottomRight"}
                  getPopupContainer={getWindowBodyContainer}
                  content={
                    <div
                      style={{
                        width: 264,
                        padding: 12,
                        display: "flex",
                        flexDirection: "column",
                        gap: 10,
                      }}
                    >
                      <Typography.Text strong style={{ fontSize: 13 }}>
                        {t("confirmCloseAllFiltered.title", { count: rows.length })}
                      </Typography.Text>
                      <Typography.Text type="secondary" size="small" style={{ lineHeight: 1.45 }}>
                        {t("confirmCloseAllFiltered.desc", { unmatched: unmatchedCount })}
                      </Typography.Text>
                      <div style={{ display: "flex", justifyContent: "flex-end", gap: 6 }}>
                        <Button size="small" onClick={() => setConfirmCloseAll(false)}>
                          {t("cancel")}
                        </Button>
                        <Button
                          size="small"
                          theme="solid"
                          type="danger"
                          onClick={() => {
                            setConfirmCloseAll(false);
                            void handleCloseAll();
                          }}
                        >
                          {t("confirmCloseAllFiltered.confirm")}
                        </Button>
                      </div>
                    </div>
                  }
                >
                  <span style={{ display: "inline-flex" }}>
                    <Button
                      size="small"
                      type="tertiary"
                      theme="light"
                      disabled={!rows.length}
                    >
                      {t("closeAllFilteredBtn", { count: rows.length })}
                    </Button>
                  </span>
                </Popover>
              </div>
            ) : (
              <Popover
                visible={confirmCloseAll}
                onVisibleChange={setConfirmCloseAll}
                trigger="click"
                position={rtl ? "bottomLeft" : "bottomRight"}
                getPopupContainer={getWindowBodyContainer}
                content={
                  <div
                    style={{
                      width: 248,
                      padding: 12,
                      display: "flex",
                      flexDirection: "column",
                      gap: 10,
                    }}
                  >
                    <Typography.Text strong style={{ fontSize: 13 }}>
                      {t("confirmCloseAll.title", { count: rows.length })}
                    </Typography.Text>
                    <Typography.Text type="secondary" size="small" style={{ lineHeight: 1.45 }}>
                      {t("confirmCloseAll.desc")}
                    </Typography.Text>
                    <div style={{ display: "flex", justifyContent: "flex-end", gap: 6 }}>
                      <Button size="small" onClick={() => setConfirmCloseAll(false)}>
                        {t("cancel")}
                      </Button>
                      <Button
                        size="small"
                        theme="solid"
                        type="danger"
                        onClick={() => {
                          setConfirmCloseAll(false);
                          void handleCloseAll();
                        }}
                      >
                        {t("confirmCloseAll.confirm")}
                      </Button>
                    </div>
                  </div>
                }
              >
                <span style={{ display: "inline-flex" }}>
                  <Button
                    size="small"
                    type="danger"
                    theme="light"
                    disabled={!rows.length}
                  >
                    {t("closeAllBtn")}
                  </Button>
                </span>
              </Popover>
            )}
          </div>
        </div>

        <div style={{ flex: 1, minHeight: 0, overflowY: "auto", overflowX: "hidden" }}>
          {filtered.length === 0 ? (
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
              <Empty description={search ? t("emptyFiltered") : t("empty")} />
              {search.trim() && (
                <Button size="small" onClick={() => setSearch("")}>
                  {t("clearFilters")}
                </Button>
              )}
            </div>
          ) : (
            <table style={{ width: "100%", borderCollapse: "collapse", tableLayout: "fixed" }}>
              <thead>
                <tr
                  style={{
                    color: "var(--semi-color-text-2)",
                    fontSize: 12,
                    textAlign: "start",
                  }}
                >
                  <th
                    style={{
                      ...stickyHeaderCellStyle,
                      padding: "10px 14px",
                      width: grouped ? "35%" : "32%",
                    }}
                  >
                    {grouped ? t("columns.appTargetGrouped") : t("columns.appTargetFlat")}
                  </th>
                  <th style={{ ...stickyHeaderCellStyle, padding: "10px 8px", width: "9%" }}>
                    {t("columns.protocol")}
                  </th>
                  <th style={{ ...stickyHeaderCellStyle, padding: "10px 10px", width: "21%" }}>
                    {t("columns.nodeListener")}
                  </th>
                  <th
                    style={{
                      ...stickyHeaderCellStyle,
                      padding: "10px 12px",
                      width: "13.5%",
                      textAlign: "end",
                    }}
                  >
                    <button
                      type="button"
                      onClick={() => toggleSort("up")}
                      style={{
                        border: "none",
                        background: "transparent",
                        padding: 0,
                        font: "inherit",
                        color:
                          sortKey === "up"
                            ? "var(--semi-color-primary)"
                            : "var(--semi-color-text-2)",
                        fontWeight: sortKey === "up" ? 700 : 600,
                        cursor: "pointer",
                        display: "inline-flex",
                        alignItems: "center",
                        gap: 3,
                      }}
                    >
                      <span>{t("columns.upload")}</span>
                      {sortKey === "up" ? (
                        sortDesc ? (
                          <IconArrowDown size="extra-small" />
                        ) : (
                          <IconArrowUp size="extra-small" />
                        )
                      ) : (
                        <span style={{ opacity: 0.45 }}>↕</span>
                      )}
                    </button>
                  </th>
                  <th
                    style={{
                      ...stickyHeaderCellStyle,
                      padding: "10px 12px",
                      width: "13.5%",
                      textAlign: "end",
                    }}
                  >
                    <button
                      type="button"
                      onClick={() => toggleSort("down")}
                      style={{
                        border: "none",
                        background: "transparent",
                        padding: 0,
                        font: "inherit",
                        color:
                          sortKey === "down"
                            ? "var(--semi-color-primary)"
                            : "var(--semi-color-text-2)",
                        fontWeight: sortKey === "down" ? 700 : 600,
                        cursor: "pointer",
                        display: "inline-flex",
                        alignItems: "center",
                        gap: 3,
                      }}
                    >
                      <span>{t("columns.download")}</span>
                      {sortKey === "down" ? (
                        sortDesc ? (
                          <IconArrowDown size="extra-small" />
                        ) : (
                          <IconArrowUp size="extra-small" />
                        )
                      ) : (
                        <span style={{ opacity: 0.45 }}>↕</span>
                      )}
                    </button>
                  </th>
                  <th
                    style={{
                      ...stickyHeaderCellStyle,
                      padding: "10px 10px",
                      width: "8%",
                      textAlign: "end",
                    }}
                  >
                    {t("columns.actions")}
                  </th>
                </tr>
              </thead>
              <tbody>
                {grouped
                  ? groups.map((g) => {
                      const open = !collapsed.has(g.key);
                      const sumUpRate = g.rows.reduce((s, r) => s + (r.uploadRate ?? 0), 0);
                      const sumDownRate = g.rows.reduce((s, r) => s + (r.downloadRate ?? 0), 0);
                      const sumUp = g.rows.reduce((s, r) => s + r.uploaded, 0);
                      const sumDown = g.rows.reduce((s, r) => s + r.downloaded, 0);
                      return (
                        <FragmentGroup
                          key={g.key}
                          group={g}
                          open={open}
                          sumUpRate={sumUpRate}
                          sumDownRate={sumDownRate}
                          sumUp={sumUp}
                          sumDown={sumDown}
                          onToggle={() => toggleGroup(g.key)}
                          onCloseRow={(id) => void handleCloseOne(id)}
                        />
                      );
                    })
                  : filtered.map((row) => (
                      <ConnectionRow
                        key={row.id}
                        row={row}
                        grouped={false}
                        onClose={() => void handleCloseOne(row.id)}
                      />
                    ))}
              </tbody>
            </table>
          )}
        </div>
      </Card>
    </PageFrame>
  );
}
