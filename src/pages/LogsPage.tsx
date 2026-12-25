import { useDeferredValue, useEffect, useMemo, useRef, useState } from "react";
import {
  Button,
  Card,
  Empty,
  Input,
  Select,
  Tag,
  Toast,
  Tooltip,
  Typography,
} from "@douyinfe/semi-ui-19";
import {
  IconChevronDown,
  IconChevronLeft,
  IconChevronRight,
  IconCopy,
  IconPause,
  IconPlay,
  IconRefresh,
  IconSearch,
} from "@douyinfe/semi-icons";
import { useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { desktopApi } from "../api/desktop";
import { errorMessage } from "../api/client";
import { isRtlLocale } from "../i18n";
import {
  filterCoreLogs,
  logTime,
  parseCoreLogs,
  type CoreLogEntry,
  type LogFilter,
  type LogLevel,
} from "../lib/coreLogs";
import { InlineAlert, PageFrame } from "../components/Primitives";

const LEVEL_COLOR: Record<LogLevel, "red" | "amber" | "blue" | "grey"> = {
  error: "red",
  warning: "amber",
  info: "blue",
  debug: "grey",
  unknown: "grey",
};

function RawLogBlock({ raw }: { raw: string }) {
  const { t } = useTranslation("logs");
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    ref.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
  }, []);
  return (
    <div
      ref={ref}
      style={{
        margin: "0 16px 12px",
        padding: "9px 12px 10px",
        background: "var(--semi-color-fill-0)",
        borderRadius: "var(--semi-border-radius-medium)",
        border: "1px solid var(--semi-color-border)",
      }}
    >
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          marginBottom: 4,
        }}
      >
        <Typography.Text type="tertiary" size="small">
          {t("rawLog")}
        </Typography.Text>
        <Button
          size="small"
          theme="outline"
          type="tertiary"
          icon={<IconCopy size="extra-small" />}
          onClick={(e) => {
            e.stopPropagation();
            navigator.clipboard?.writeText(raw).catch(() => {});
            Toast.success({ content: t("copiedRawLog"), duration: 1.4, showClose: false });
          }}
          style={{ height: 22, padding: "0 7px", fontSize: 11.5 }}
        >
          {t("copy")}
        </Button>
      </div>
      <pre
        dir="ltr"
        style={{
          margin: 0,
          fontSize: 12,
          lineHeight: 1.65,
          color: "var(--semi-color-text-1)",
          whiteSpace: "pre-wrap",
          overflowWrap: "anywhere",
          fontFamily: "Consolas, monospace",
          userSelect: "text",
        }}
      >
        {raw}
      </pre>
    </div>
  );
}

export function LogsPage() {
  const { t, i18n } = useTranslation("logs");
  const [query, setQuery] = useState("");
  const deferredQuery = useDeferredValue(query);
  const [levelFilter, setLevelFilter] = useState<LogFilter>("all");
  const [frozenLogs, setFrozenLogs] = useState<CoreLogEntry[] | null>(null);
  const [expandedIds, setExpandedIds] = useState<Set<string>>(() => new Set());

  const logsQuery = useQuery({
    queryKey: ["core-log"],
    queryFn: desktopApi.logs,
    retry: false,
    refetchInterval: 3000,
  });

  const liveLogs = useMemo(() => {
    const snapshot = logsQuery.data;
    return parseCoreLogs(
      snapshot?.text ?? "", snapshot?.routes, snapshot?.labels_since, snapshot?.leaves, snapshot?.unlabelled,
    );
  }, [logsQuery.data]);
  const paused = frozenLogs !== null;
  const activeSource = frozenLogs ?? liveLogs;

  const pendingNewCount = useMemo(() => {
    if (!frozenLogs) return 0;
    if (frozenLogs.length === 0) return liveLogs.length;
    const lastId = frozenLogs[frozenLogs.length - 1].id;
    const idx = liveLogs.findIndex((entry) => entry.id === lastId);
    return idx >= 0 ? Math.max(0, liveLogs.length - 1 - idx) : liveLogs.length;
  }, [frozenLogs, liveLogs]);

  const pauseNow = () => {
    if (!frozenLogs) setFrozenLogs(liveLogs);
  };

  const resumeNow = () => {
    setFrozenLogs(null);
  };

  const visible = useMemo(
    () => filterCoreLogs([...activeSource].reverse(), levelFilter, deferredQuery),
    [activeSource, levelFilter, deferredQuery],
  );

  const toggleExpand = (id: string) => {
    const isOpening = !expandedIds.has(id);
    if (isOpening && !paused) pauseNow();
    setExpandedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  return (
    <PageFrame title={t("title")} scrollable={false}>
      {logsQuery.isError && (
        <div style={{ marginBottom: 10, flexShrink: 0 }}>
          <InlineAlert type="danger" description={errorMessage(logsQuery.error)} />
        </div>
      )}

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
        <div
          style={{
            padding: "12px 16px",
            borderBottom: "1px solid var(--semi-color-border)",
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 12,
            flexShrink: 0,
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            <Typography.Text strong>{t("coreLogs")}</Typography.Text>
            <Typography.Text type="tertiary" size="small" className="tabular-nums">
              {paused
                ? t("countPaused", { count: visible.length })
                : t("countLive", { count: visible.length })}
            </Typography.Text>
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <Button
              size="small"
              type={paused && pendingNewCount > 0 ? "primary" : "tertiary"}
              theme={paused && pendingNewCount > 0 ? "light" : undefined}
              icon={paused ? <IconPlay /> : <IconPause />}
              onClick={() => (paused ? resumeNow() : pauseNow())}
            >
              {paused
                ? pendingNewCount > 0
                  ? t("resumeWithPending", { count: pendingNewCount })
                  : t("resume")
                : t("pause")}
            </Button>
            <Button
              size="small"
              loading={logsQuery.isFetching && !paused}
              icon={<IconRefresh />}
              onClick={() => {
                setFrozenLogs(null);
                void logsQuery.refetch();
              }}
            >
              {t("refresh")}
            </Button>
          </div>
        </div>

        <div
          style={{
            padding: "10px 16px",
            borderBottom: "1px solid var(--semi-color-border)",
            display: "flex",
            gap: 10,
            alignItems: "center",
            flexShrink: 0,
          }}
        >
          <Input
            prefix={<IconSearch />}
            placeholder={t("searchPlaceholder")}
            value={query}
            onChange={setQuery}
            showClear
            composition
            style={{ flex: 1 }}
          />
          <Select
            value={levelFilter}
            onChange={(v) => setLevelFilter(String(v) as LogFilter)}
            style={{ width: 150 }}
            optionList={[
              { value: "all", label: t("filter.all") },
              { value: "problems", label: t("filter.problems") },
              { value: "error", label: t("levels.error") },
              { value: "warning", label: t("levels.warning") },
              { value: "info", label: t("levels.info") },
              { value: "debug", label: t("levels.debug") },
            ]}
          />
        </div>

        <div
          style={{ flex: 1, minHeight: 0, overflowY: "auto" }}
          onScroll={(e) => {
            if (!paused && e.currentTarget.scrollTop > 24) pauseNow();
          }}
        >
          {visible.length === 0 ? (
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
              <Empty
                description={query || levelFilter !== "all" ? t("emptyFiltered") : t("empty")}
              />
              {(query.trim() || levelFilter !== "all") && (
                <Button
                  size="small"
                  onClick={() => {
                    setQuery("");
                    setLevelFilter("all");
                  }}
                >
                  {t("clearFilters")}
                </Button>
              )}
            </div>
          ) : (
            visible.map((entry) => {
              const open = expandedIds.has(entry.id);
              const color = LEVEL_COLOR[entry.level];
              const levelLabel = t(`levels.${entry.level}`);
              const timeLabel = logTime(entry.timestamp);
              const firstLine = entry.message.split("\n")[0] ?? entry.message;
              const routeMatch = firstLine.match(
                /^(.*?)\s+(?:match\s+\S+\s+using|using|via)\s+(.+)$/i,
              );
              const mainMessage = routeMatch ? routeMatch[1] : firstLine;
              const matchedExit = routeMatch ? routeMatch[2] : null;
              return (
                <div key={entry.id} style={{ borderBottom: "1px solid var(--semi-color-border)" }}>
                  <div
                    role="button"
                    tabIndex={0}
                    aria-expanded={open}
                    onClick={() => toggleExpand(entry.id)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" || e.key === " ") {
                        e.preventDefault();
                        toggleExpand(entry.id);
                      }
                    }}
                    style={{
                      display: "grid",
                      gridTemplateColumns: "126px 56px minmax(0, 1fr) 20px",
                      gap: 12,
                      padding: "10px 16px",
                      alignItems: "center",
                      cursor: "pointer",
                    }}
                  >
                    <Typography.Text type="tertiary" size="small" className="tabular-nums">
                      {timeLabel}
                    </Typography.Text>
                    <Tag size="small" color={color}>
                      {levelLabel}
                    </Tag>
                    <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
                      <Typography.Text
                        ellipsis={{ showTooltip: false }}
                        style={{ fontSize: 13, flex: 1, minWidth: 0 }}
                      >
                        {mainMessage}
                      </Typography.Text>
                      {matchedExit && (
                        <Tooltip
                          content={matchedExit}
                          position={isRtlLocale(i18n.language) ? "right" : "left"}
                        >
                          <span style={{ display: "inline-flex", flexShrink: 0, maxWidth: 230 }}>
                            <Tag size="small" color="grey" style={{ maxWidth: 230 }}>
                              <Typography.Text
                                size="small"
                                ellipsis={{ showTooltip: false }}
                                style={{ maxWidth: 210, color: "inherit" }}
                              >
                                {isRtlLocale(i18n.language) ? "←" : "→"} {matchedExit}
                              </Typography.Text>
                            </Tag>
                          </span>
                        </Tooltip>
                      )}
                    </div>
                    <span style={{ color: "var(--semi-color-text-2)", display: "inline-flex" }}>
                      {open ? (
                        <IconChevronDown size="small" />
                      ) : isRtlLocale(i18n.language) ? (
                        <IconChevronLeft size="small" />
                      ) : (
                        <IconChevronRight size="small" />
                      )}
                    </span>
                  </div>
                  {open && <RawLogBlock raw={entry.raw} />}
                </div>
              );
            })
          )}
        </div>
      </Card>
    </PageFrame>
  );
}
