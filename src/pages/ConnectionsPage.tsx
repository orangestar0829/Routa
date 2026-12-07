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
  IconChevronRight,
  IconClose,
  IconSearch,
} from "@douyinfe/semi-icons";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { desktopApi } from "../api/desktop";
import { errorMessage, useStatus } from "../api/client";
import { createConnectionSampler, type LiveConnection } from "../lib/connections";
import { formatBytes, formatRate } from "../lib/format";
import { getWindowBodyContainer, InlineAlert, PageFrame } from "../components/Primitives";
import { useApplyResult } from "../components/ApplyResultSnackbar";

function appNameOf(processPath: string): { key: string; name: string } {
  const clean = processPath.trim();
  return {
    key: clean.replace(/\\/g, "/").toLowerCase(),
    name: clean.split(/[\\/]/).pop() || "未识别应用",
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
            {appNameOf(row.process).name}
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
          <span title={row.route || row.node || undefined}>{row.node || row.route || "节点未确认"}</span>
        </Typography.Text>
        <Typography.Text
          type="tertiary"
          size="small"
          ellipsis={{ showTooltip: false }}
          title={row.listener}
          style={{ display: "block", fontSize: 11 }}
        >
          {row.listener}
        </Typography.Text>
      </td>
      <td
        className="tabular-nums"
        style={{ padding: "9px 12px", textAlign: "right", whiteSpace: "nowrap" }}
      >
        <div style={{ fontWeight: 500 }}>{formatRate(row.uploadRate ?? 0)}</div>
        <Typography.Text type="tertiary" size="small" style={{ fontSize: 11 }}>
          累计 {formatBytes(row.uploaded)}
        </Typography.Text>
      </td>
      <td
        className="tabular-nums"
        style={{ padding: "9px 12px", textAlign: "right", whiteSpace: "nowrap" }}
      >
        <div style={{ fontWeight: 500 }}>{formatRate(row.downloadRate ?? 0)}</div>
        <Typography.Text type="tertiary" size="small" style={{ fontSize: 11 }}>
          累计 {formatBytes(row.downloaded)}
        </Typography.Text>
      </td>
      <td style={{ padding: "9px 10px", textAlign: "right" }}>
        <Tooltip content="断开此连接">
          <span style={{ display: "inline-flex" }}>
            <Button
              size="small"
              theme="borderless"
              type="danger"
              aria-label={`断开 ${row.target}`}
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
  return (
    <>
      <tr
        role="button"
        tabIndex={0}
        aria-expanded={open}
        aria-label={`${group.name}，${group.rows.length} 个连接，点击${open ? "收起" : "展开"}`}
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
            {open ? <IconChevronDown size="small" /> : <IconChevronRight size="small" />}
            <Typography.Text strong ellipsis={{ showTooltip: false }}>
              {group.name}
            </Typography.Text>
            <Typography.Text type="tertiary" size="small" style={{ flexShrink: 0 }}>
              {group.rows.length} 个连接
            </Typography.Text>
          </div>
        </td>
        <td
          className="tabular-nums"
          style={{ padding: "8px 12px", textAlign: "right", whiteSpace: "nowrap" }}
        >
          <div style={{ fontSize: 13, fontWeight: 500 }}>{formatRate(sumUpRate)}</div>
          <Typography.Text type="tertiary" size="small" style={{ fontSize: 11 }}>
            累计 {formatBytes(sumUp)}
          </Typography.Text>
        </td>
        <td
          className="tabular-nums"
          style={{ padding: "8px 12px", textAlign: "right", whiteSpace: "nowrap" }}
        >
          <div style={{ fontSize: 13, fontWeight: 500 }}>{formatRate(sumDownRate)}</div>
          <Typography.Text type="tertiary" size="small" style={{ fontSize: 11 }}>
            累计 {formatBytes(sumDown)}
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
      Toast.info({ content: "连接已断开", duration: 1.4, showClose: false });
      void qc.invalidateQueries({ queryKey: ["connections"] });
    } catch (e) {
      showError(errorMessage(e));
    }
  };

  const handleCloseAll = async () => {
    try {
      await desktopApi.closeAllConnections();
      Toast.success({ content: "已关闭全部活动连接", duration: 1.5, showClose: false });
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
        content: `已断开匹配的 ${succeeded} 个连接`,
        duration: 1.6,
        showClose: false,
      });
    } else if (succeeded > 0) {
      Toast.warning({
        content: `已断开 ${succeeded} 个连接，${failed.length} 个断开失败`,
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
    const base = !q
      ? rows
      : rows.filter((c) =>
          `${c.target} ${c.process} ${c.node} ${c.route ?? ""} ${c.listener} ${c.protocol}`
            .toLowerCase()
            .includes(q),
        );
    if (!sortKey) return base;
    return [...base].sort((a, b) => {
      const av = (sortKey === "down" ? a.downloadRate : a.uploadRate) ?? 0;
      const bv = (sortKey === "down" ? b.downloadRate : b.uploadRate) ?? 0;
      return sortDesc ? bv - av : av - bv;
    });
  }, [rows, deferredSearch, sortKey, sortDesc]);

  const isFiltered = Boolean(deferredSearch.trim()) && filtered.length !== rows.length;
  const unmatchedCount = Math.max(0, rows.length - filtered.length);

  useEffect(() => {
    setConfirmCloseAll(false);
    setConfirmCloseFiltered(false);
  }, [isFiltered]);

  const groups = useMemo(() => {
    const map = new Map<string, { key: string; name: string; rows: LiveConnection[] }>();
    for (const row of filtered) {
      const app = appNameOf(row.process);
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
  }, [filtered, sortKey, sortDesc]);

  const toggleGroup = (key: string) => {
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  };

  return (
    <PageFrame title="连接" scrollable={false}>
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
              description={`获取连接失败（当前列表可能已过期）：${errorMessage(query.error)}`}
              action={
                <Button size="small" onClick={() => void query.refetch()}>
                  重试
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
            <Typography.Text strong>当前连接</Typography.Text>
            <Tag size="small" color="grey" className="tabular-nums">
              {isFiltered ? `${filtered.length} / ${rows.length} 个连接` : `${rows.length} 个连接`}
            </Tag>
          </div>

          <div style={{ display: "flex", alignItems: "center", gap: 12, flexWrap: "wrap" }}>
            <Input
              prefix={<IconSearch />}
              placeholder="搜索目标、应用或节点"
              value={search}
              onChange={setSearch}
              showClear
              style={{ width: 210 }}
            />
            <Checkbox checked={grouped} onChange={(e) => setGrouped(Boolean(e.target.checked))}>
              按应用分组
            </Checkbox>

            <Divider layout="vertical" style={{ height: 18, margin: "0 4px" }} />

            {isFiltered ? (
              <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                <Popover
                  visible={confirmCloseFiltered}
                  onVisibleChange={setConfirmCloseFiltered}
                  trigger="click"
                  position="bottomRight"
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
                        断开当前筛选出的 {filtered.length} 个连接？
                      </Typography.Text>
                      <Typography.Text type="secondary" size="small" style={{ lineHeight: 1.45 }}>
                        仅中断当前列表中的匹配连接，其余 {unmatchedCount} 个未筛选连接不受影响。
                      </Typography.Text>
                      <div style={{ display: "flex", justifyContent: "flex-end", gap: 6 }}>
                        <Button size="small" onClick={() => setConfirmCloseFiltered(false)}>
                          取消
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
                          确认断开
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
                      断开匹配项 ({filtered.length})
                    </Button>
                  </span>
                </Popover>

                <Popover
                  visible={confirmCloseAll}
                  onVisibleChange={setConfirmCloseAll}
                  trigger="click"
                  position="bottomRight"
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
                        断开全部 {rows.length} 个活动连接？
                      </Typography.Text>
                      <Typography.Text type="secondary" size="small" style={{ lineHeight: 1.45 }}>
                        包括当前未在筛选结果中的 {unmatchedCount} 个连接也会一并中断。
                      </Typography.Text>
                      <div style={{ display: "flex", justifyContent: "flex-end", gap: 6 }}>
                        <Button size="small" onClick={() => setConfirmCloseAll(false)}>
                          取消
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
                          断开全部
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
                      断开全部 ({rows.length})
                    </Button>
                  </span>
                </Popover>
              </div>
            ) : (
              <Popover
                visible={confirmCloseAll}
                onVisibleChange={setConfirmCloseAll}
                trigger="click"
                position="bottomRight"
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
                      关闭全部 {rows.length} 个活动连接？
                    </Typography.Text>
                    <Typography.Text type="secondary" size="small" style={{ lineHeight: 1.45 }}>
                      正在传输的请求将被立即中断，相关应用可能会短暂重连。
                    </Typography.Text>
                    <div style={{ display: "flex", justifyContent: "flex-end", gap: 6 }}>
                      <Button size="small" onClick={() => setConfirmCloseAll(false)}>
                        取消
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
                        确认关闭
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
                    全部关闭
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
              <Empty description={search ? "没有匹配的连接" : "当前没有活动连接"} />
              {search.trim() && (
                <Button size="small" onClick={() => setSearch("")}>
                  清空筛选条件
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
                    textAlign: "left",
                  }}
                >
                  <th
                    style={{
                      ...stickyHeaderCellStyle,
                      padding: "10px 14px",
                      width: grouped ? "35%" : "32%",
                    }}
                  >
                    {grouped ? "应用 / 目标" : "应用 · 目标"}
                  </th>
                  <th style={{ ...stickyHeaderCellStyle, padding: "10px 8px", width: "9%" }}>
                    协议
                  </th>
                  <th style={{ ...stickyHeaderCellStyle, padding: "10px 10px", width: "21%" }}>
                    节点 / 代理
                  </th>
                  <th
                    style={{
                      ...stickyHeaderCellStyle,
                      padding: "10px 12px",
                      width: "13.5%",
                      textAlign: "right",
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
                      <span>上传</span>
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
                      textAlign: "right",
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
                      <span>下载</span>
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
                      textAlign: "right",
                    }}
                  >
                    操作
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
