import { DnsDiversion } from "../components/DnsDiversion";
import { serviceLabel, tunLabel, guardLabel } from "../lib/routingStatus";
import { Fragment, useEffect, useMemo, useState, type ReactNode } from "react";
import {
  Button,
  Card,
  Divider,
  Input,
  InputNumber,
  Select,
  Switch,
  Tabs,
  Toast,
  Typography,
} from "@douyinfe/semi-ui-19";
import { IconChevronLeft, IconChevronRight, IconExternalOpen } from "@douyinfe/semi-icons";
import { useNavigate, useSearchParams } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import {
  commands,
  type ExitMember,
  type NodeRef,
  type Settings,
  type TaskbarStatusMode,
  type TaskbarTraffic,
} from "../bindings";
import { errorMessage, formatBackendText, useModel, useOpenLogDir, useStatus } from "../api/client";
import { useTranslation } from "react-i18next";
import { isResolvedLanguage, isRtlLocale, syncResolvedLanguage } from "../i18n";
import { desktopApi, type Language, useDesktopMutation, useDesktopState } from "../api/desktop";
import {
  useProcRouteCleanup,
  useProcRouteStatus,
  useProcRouteUninstall,
  useSetExitPrompt,
} from "../api/procroute";
import { settingsSaveMessage, useSettingsSave } from "../api/settings";
import { checkUpdate, installUpdate, useUpdate } from "../api/update";
import {
  describeMonitorTarget,
  summarizeMonitorTargets,
} from "../lib/monitor";
import { expandMembers, nodeKey } from "../lib/refs";
import {
  detectDesktopPlatform,
  isGuardSupported,
  resolveDesktopCapabilities,
} from "../lib/processRule";
import { ConfirmDeleteModal } from "../components/ConfirmModal";
import { InfoButton, InlineAlert, PageFrame } from "../components/Primitives";
import { ListenerRulesModal } from "../components/ListenerRoutingEditor";
import { useApplyResult } from "../components/ApplyResultSnackbar";
import pkg from "../../package.json";

export function SettingsRow({
  label,
  hint,
  description,
  below,
  children,
}: {
  label: ReactNode;
  hint?: string;
  description?: ReactNode;
  below?: ReactNode;
  children?: ReactNode;
}) {
  const { t } = useTranslation("settings");
  return (
    <div style={{ padding: "13px 18px" }}>
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 16,
          minHeight: 34,
          flexWrap: "wrap",
        }}
      >
        <div style={{ flex: "1 1 240px", minWidth: 0 }}>
          <div
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: 6,
              fontSize: 14,
              fontWeight: 500,
              color: "var(--semi-color-text-0)",
            }}
          >
            <span>{label}</span>
            {hint && (
              <InfoButton
                content={hint}
                label={t("rowHintLabel", {
                  label: typeof label === "string" ? label : t("rowHintFallback"),
                })}
              />
            )}
          </div>
          {description && (
            <Typography.Text
              type="secondary"
              size="small"
              style={{ display: "block", marginTop: 2 }}
            >
              {description}
            </Typography.Text>
          )}
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: 10 }}>{children}</div>
      </div>
      {below && <div style={{ marginTop: 12 }}>{below}</div>}
    </div>
  );
}

export function SettingsSection({
  title,
  action,
  footer,
  children,
}: {
  title: string;
  action?: ReactNode;
  footer?: ReactNode;
  children: ReactNode[];
}) {
  const rows = children.filter(Boolean);
  return (
    <section style={{ display: "flex", flexDirection: "column", gap: 8 }}>
      <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
        <Typography.Text strong type="tertiary" size="small">
          {title}
        </Typography.Text>
        {action}
      </div>
      <Card
        bordered
        bodyStyle={{ padding: 0 }}
        style={{ borderRadius: "var(--semi-border-radius-large)", overflow: "hidden" }}
      >
        {rows.map((row, idx) => (
          <Fragment key={idx}>
            {idx > 0 && <Divider margin={0} />}
            {row}
          </Fragment>
        ))}
        {footer}
      </Card>
    </section>
  );
}

function NodeMonitorSection({
  savePatch,
}: {
  savePatch: (patch: Partial<Settings>) => Promise<unknown>;
}) {
  const { t } = useTranslation("settings");
  const qc = useQueryClient();
  const { data: model } = useModel();
  const { data: status } = useStatus();
  const [showAll, setShowAll] = useState(false);
  const [probing, setProbing] = useState(false);
  const [limitDraft, setLimitDraft] = useState<string>("");

  const nm = model?.settings.node_monitor;

  useEffect(() => {
    if (nm) {
      setLimitDraft(nm.latency_limit_ms == null ? "" : String(nm.latency_limit_ms));
    }
  }, [nm?.latency_limit_ms]);

  const nodeOptions = useMemo(() => {
    if (!model) return [];
    return [
      ...model.subscriptions.flatMap((s) =>
        s.nodes.map((n) => ({
          ref: { subscription_id: s.id, name: n.name } as NodeRef,
          label: `${n.name} · ${s.name}`,
        })),
      ),
      ...model.manual_nodes.map((n) => ({
        ref: { manual_id: n.id } as NodeRef,
        label: t("nodeMonitor.manualNodeLabel", { name: n.name }),
      })),
    ];
  }, [model, t]);

  if (!nm || !model) return null;

  const selectedKeys = expandMembers(model, nm.members).map(nodeKey);
  const monitorTargets = status?.monitor.targets ?? [];
  const monSummary = summarizeMonitorTargets(monitorTargets);
  const shownTargets = showAll ? monitorTargets : monitorTargets.slice(0, 5);

  const baseIntervals = [
    { value: 60, label: t("monitor.intervalMin", { n: 1 }) },
    { value: 300, label: t("monitor.intervalMin", { n: 5 }) },
    { value: 600, label: t("monitor.intervalMin", { n: 10 }) },
    { value: 1800, label: t("monitor.intervalMin", { n: 30 }) },
  ];
  const intervalOptions = baseIntervals.some((o) => o.value === nm.interval_secs)
    ? baseIntervals
    : [
        ...baseIntervals,
        {
          value: nm.interval_secs,
          label:
            nm.interval_secs < 60
              ? t("monitor.intervalSec", { n: nm.interval_secs })
              : t("monitor.intervalMin", { n: Math.round(nm.interval_secs / 60) }),
        },
      ].sort((a, b) => a.value - b.value);

  const handleToggleEnable = async (enabled: boolean) => {
    let members = nm.members;
    if (enabled && members.length === 0) {
      const res = await commands.monitorInUseNodes();
      if (res.status === "ok" && res.data.nodes.length > 0) {
        members = res.data.nodes;
      }
    }
    await savePatch({ node_monitor: { ...nm, enabled, members } });
  };

  const commitLimit = () => {
    const trimmed = limitDraft.trim();
    if (trimmed === "") {
      if (nm.latency_limit_ms !== null) {
        void savePatch({ node_monitor: { ...nm, latency_limit_ms: null } });
      }
      return;
    }
    const n = Number(trimmed);
    if (!Number.isInteger(n) || n < 1 || n > 60_000) {
      setLimitDraft(nm.latency_limit_ms == null ? "" : String(nm.latency_limit_ms));
      Toast.warning({ content: t("nodeMonitor.limitValidationError"), duration: 2 });
      return;
    }
    if (n !== nm.latency_limit_ms) {
      void savePatch({ node_monitor: { ...nm, latency_limit_ms: n } });
    }
  };

  const handleProbeNow = async () => {
    setProbing(true);
    try {
      await commands.monitorProbeNow();
      void qc.invalidateQueries({ queryKey: ["status"] });
      Toast.success({ content: t("nodeMonitor.probeDone"), duration: 1.6, showClose: false });
    } finally {
      setProbing(false);
    }
  };

  return (
    <SettingsSection
      title={t("nodeMonitor.title")}
      footer={
        nm.enabled ? (
          <div
            style={{
              padding: "12px 18px",
              borderTop: "1px solid var(--semi-color-border)",
              background: "var(--semi-color-fill-0)",
              display: "flex",
              flexDirection: "column",
              gap: 10,
            }}
          >
            <div
              style={{
                display: "flex",
                justifyContent: "space-between",
                alignItems: "center",
                gap: 12,
              }}
            >
              <Typography.Text type="secondary" size="small" className="tabular-nums">
                {monitorTargets.length === 0
                  ? t("nodeMonitor.emptyTargets")
                  : monSummary.ok === 0 && monSummary.pending === 0 && monSummary.down === 0
                    ? t("nodeMonitor.waitingSummary", { count: monitorTargets.length })
                    : [
                        t("nodeMonitor.summaryOk", { count: monSummary.ok }),
                        monSummary.pending > 0
                          ? t("nodeMonitor.summaryPending", { count: monSummary.pending })
                          : null,
                        monSummary.down > 0
                          ? t("nodeMonitor.summaryDown", { count: monSummary.down })
                          : null,
                      ]
                        .filter(Boolean)
                        .join(" · ")}
              </Typography.Text>
              <Button
                size="small"
                loading={probing}
                disabled={!monitorTargets.length || status?.core !== "Running"}
                onClick={() => void handleProbeNow()}
              >
                {probing ? t("nodeMonitor.probing") : t("nodeMonitor.probeNow")}
              </Button>
            </div>

            {shownTargets.length > 0 && (
              <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                {shownTargets.map((target) => {
                  const display = describeMonitorTarget(target, nm.fail_threshold);
                  return (
                    <div
                      key={target.proxy}
                      style={{ display: "flex", alignItems: "center", gap: 8, fontSize: 13 }}
                    >
                      <span
                        style={{
                          width: 7,
                          height: 7,
                          borderRadius: "50%",
                          background: display.dotColor,
                          flexShrink: 0,
                        }}
                      />
                      <span style={{ fontWeight: 500 }}>{target.label}</span>
                      <Typography.Text type="tertiary" size="small" style={{ flex: 1 }}>
                        {target.used_by.join(" · ")}
                      </Typography.Text>
                      <Typography.Text
                        size="small"
                        className="tabular-nums"
                        style={{ color: display.textColor }}
                      >
                        {display.text}
                      </Typography.Text>
                    </div>
                  );
                })}
                {monitorTargets.length > 5 && (
                  <Button
                    size="small"
                    theme="borderless"
                    style={{ alignSelf: "flex-start", padding: 0 }}
                    onClick={() => setShowAll(!showAll)}
                  >
                    {showAll
                      ? t("nodeMonitor.collapse")
                      : t("nodeMonitor.showAll", { count: monitorTargets.length })}
                  </Button>
                )}
              </div>
            )}
          </div>
        ) : undefined
      }
    >
      {[
        <SettingsRow
          key="mon-enable"
          label={t("nodeMonitor.title")}
          hint={t("nodeMonitor.enableHint")}
        >
          <Switch
            aria-label={t("nodeMonitor.title")}
            checked={nm.enabled}
            onChange={(v) => void handleToggleEnable(v)}
          />
        </SettingsRow>,
        nm.enabled ? (
          <SettingsRow
            key="mon-members"
            label={t("nodeMonitor.membersLabel", { count: monitorTargets.length })}
            below={
              <Select
                multiple
                filter
                style={{ width: "100%" }}
                placeholder={t("nodeMonitor.membersPlaceholder")}
                value={selectedKeys}
                onChange={(vals) => {
                  const keys = Array.isArray(vals) ? vals.map(String) : [];
                  const keySet = new Set(keys);
                  const coveredKeys = new Set<string>();
                  const next: ExitMember[] = [];
                  for (const m of nm.members) {
                    if ("group" in m) {
                      const gNodes = expandMembers(model, [m]);
                      if (gNodes.length > 0 && gNodes.every((r) => keySet.has(nodeKey(r)))) {
                        next.push(m);
                        gNodes.forEach((r) => coveredKeys.add(nodeKey(r)));
                      }
                    }
                  }
                  for (const k of keys) {
                    if (coveredKeys.has(k)) continue;
                    const found = nodeOptions.find((o) => nodeKey(o.ref) === k)?.ref;
                    if (found) {
                      coveredKeys.add(k);
                      next.push(found);
                    }
                  }
                  void savePatch({ node_monitor: { ...nm, members: next } });
                }}
                optionList={nodeOptions.map((o) => ({ value: nodeKey(o.ref), label: o.label }))}
              />
            }
          />
        ) : null,
        nm.enabled ? (
          <SettingsRow key="mon-interval" label={t("nodeMonitor.intervalLabel")}>
            <Select
              style={{ width: 160 }}
              value={nm.interval_secs}
              onChange={(v) =>
                void savePatch({ node_monitor: { ...nm, interval_secs: Number(v) } })
              }
              optionList={intervalOptions}
            />
          </SettingsRow>
        ) : null,
        nm.enabled ? (
          <SettingsRow
            key="mon-threshold"
            label={t("nodeMonitor.thresholdLabel")}
            hint={t("nodeMonitor.thresholdHint")}
          >
            <Select
              style={{ width: 160 }}
              value={nm.fail_threshold}
              onChange={(v) =>
                void savePatch({ node_monitor: { ...nm, fail_threshold: Number(v) } })
              }
              optionList={[
                { value: 1, label: t("nodeMonitor.thresholdOnce") },
                { value: 2, label: t("nodeMonitor.thresholdConsecutive", { count: 2 }) },
                { value: 3, label: t("nodeMonitor.thresholdConsecutive", { count: 3 }) },
                { value: 5, label: t("nodeMonitor.thresholdConsecutive", { count: 5 }) },
              ]}
            />
          </SettingsRow>
        ) : null,
        nm.enabled ? (
          <SettingsRow
            key="mon-limit"
            label={t("nodeMonitor.limitLabel")}
            hint={t("nodeMonitor.limitHint")}
          >
            <Input
              type="number"
              placeholder={t("nodeMonitor.limitPlaceholder")}
              suffix="ms"
              style={{ width: 160 }}
              value={limitDraft}
              onChange={setLimitDraft}
              onBlur={commitLimit}
              onEnterPress={(e) => {
                commitLimit();
                (e.target as HTMLInputElement)?.blur?.();
              }}
            />
          </SettingsRow>
        ) : null,
        nm.enabled ? (
          <SettingsRow
            key="mon-recovery"
            label={t("nodeMonitor.recoveryLabel")}
            hint={t("nodeMonitor.recoveryHint")}
          >
            <Switch
              aria-label={t("nodeMonitor.recoveryLabel")}
              checked={nm.notify_recovery}
              onChange={(v) =>
                void savePatch({ node_monitor: { ...nm, notify_recovery: v } })
              }
            />
          </SettingsRow>
        ) : null,
      ]}
    </SettingsSection>
  );
}

export function UpdateSection() {
  const { t } = useTranslation("settings");
  const qc = useQueryClient();
  const { data: update } = useUpdate();
  const { data: desktop } = useDesktopState();
  const { showError } = useApplyResult();
  const [checking, setChecking] = useState(false);
  const [installing, setInstalling] = useState(false);

  const platform = detectDesktopPlatform(desktop?.platform);
  const updateInfoKey =
    platform === "macos"
      ? "update.infoContentMacos"
      : platform === "linux"
        ? "update.infoContentLinux"
        : "update.infoContent";

  const appVersion = update?.current_version ?? pkg.version;
  const st = update?.state;
  const unsupported = st?.kind === "Unsupported";
  const busy =
    checking || installing || st?.kind === "Checking" || st?.kind === "Downloading";

  const dlPct =
    st?.kind === "Downloading" && st.total && st.total > 0
      ? Math.min(100, Math.round((st.received / st.total) * 100))
      : null;

  const desc = !st || st.kind === "Idle"
    ? t("update.upToDate")
    : st.kind === "Unsupported"
      ? t("update.unsupported")
      : st.kind === "Checking"
        ? t("update.checking")
        : st.kind === "Downloading"
          ? dlPct != null
            ? t("update.downloadingPct", { version: st.version, pct: dlPct })
            : t("update.downloading", { version: st.version })
          : st.kind === "Failed"
            ? t("update.checkFailed", { message: formatBackendText(st.message) })
            : t("update.ready", { version: st.version });

  return (
    <SettingsSection
      title={t("update.title")}
      action={
        <InfoButton
          label={t("update.infoLabel")}
          content={t(updateInfoKey)}
        />
      }
    >
      {[
        <SettingsRow key="ver" label={t("update.currentVersion", { version: appVersion })} description={desc}>
          <Button
            loading={busy && st?.kind !== "Ready"}
            disabled={unsupported}
            onClick={async () => {
              setChecking(true);
              try {
                const view = await checkUpdate();
                void qc.invalidateQueries({ queryKey: ["update"] });
                if (view.state.kind === "Idle") {
                  Toast.info({ content: t("update.alreadyLatest"), duration: 1.6, showClose: false });
                } else if (view.state.kind === "Ready" || view.state.kind === "Downloading") {
                  Toast.success({
                    content: t("update.foundNew", { version: view.state.version }),
                    duration: 1.8,
                    showClose: false,
                  });
                } else if (view.state.kind === "Failed") {
                  showError(t("update.checkFailed", { message: formatBackendText(view.state.message) }));
                }
              } catch (e) {
                showError(errorMessage(e));
              } finally {
                setChecking(false);
              }
            }}
          >
            {t("update.checkNow")}
          </Button>
          {st?.kind === "Ready" && (
            <Button
              theme="solid"
              type="primary"
              loading={installing}
              onClick={async () => {
                setInstalling(true);
                try {
                  await installUpdate();
                } catch (e) {
                  setInstalling(false);
                  showError(errorMessage(e));
                }
              }}
            >
              {t("update.installNow")}
            </Button>
          )}
        </SettingsRow>,
      ]}
    </SettingsSection>
  );
}

export function SettingsPage() {
  const { t, i18n } = useTranslation("settings");
  const rtl = isRtlLocale(i18n.language);
  const navigate = useNavigate();
  const [searchParams, setSearchParams] = useSearchParams();
  const { show: showOutcome, showError } = useApplyResult();

  const { data: model } = useModel();
  const { data: status } = useStatus();
  const { data: desktop } = useDesktopState();
  const { data: procStatus } = useProcRouteStatus();
  const saveSettings = useSettingsSave();
  const setExitPrompt = useSetExitPrompt();
  const openLogDir = useOpenLogDir();
  const cleanupRules = useProcRouteCleanup();
  const uninstallComp = useProcRouteUninstall();
  const desktopMut = useDesktopMutation((fn: () => Promise<unknown>) => fn());

  const activeTab = searchParams.get("tab") ?? "general";

  const [portDraft, setPortDraft] = useState("9090");
  const [urlDraft, setUrlDraft] = useState("");
  const [urlErr, setUrlErr] = useState("");
  const [portErr, setPortErr] = useState("");
  const [sysPortDraft, setSysPortDraft] = useState<number | string>("");
  const [editingSysRules, setEditingSysRules] = useState(false);
  const [confirmAction, setConfirmAction] = useState<"cleanup" | "uninstall" | null>(null);

  const settings = model?.settings;
  const prefs = desktop?.preferences;
  const listeners = useMemo(() => (model?.listeners ?? []), [model]);
  const managed = useMemo(() => listeners.find((l) => l.managed) ?? null, [listeners]);
  const sysAllowLan = managed ? !["127.0.0.1", "::1", "localhost"].includes(managed.listen) : false;
  const effectiveCaps = resolveDesktopCapabilities(desktop?.capabilities);
  const currentPlatform = detectDesktopPlatform(desktop?.platform);
  const processRoutingSupported = effectiveCaps?.process_routing ?? true;
  const guardSupported = isGuardSupported(
    effectiveCaps?.guard,
    procStatus?.guard_state,
  );
  const tunSupported =
    effectiveCaps?.tun ??
    (!procStatus || procStatus.guard_state !== "Unsupported");
  const showTaskbarSection =
    effectiveCaps?.taskbar_status ?? currentPlatform === "windows";
  const trayAvailable = effectiveCaps?.tray_available ?? true;
  const showMenubarSection = currentPlatform === "macos" && trayAvailable;
  const appTranslocated = effectiveCaps?.app_translocated ?? false;
  const activeListeners = useMemo(
    () => listeners.filter((l) => l.user_enabled),
    [listeners],
  );

  useEffect(() => {
    if (managed) setSysPortDraft(managed.port);
  }, [managed?.port]);

  useEffect(() => {
    if (settings) {
      setPortDraft(String(settings.controller_port));
      setUrlDraft(settings.delay_test_url);
    }
  }, [settings?.controller_port, settings?.delay_test_url]);

  const saveSettingsPatch = async (patch: Partial<Settings>, showApply = false): Promise<boolean> => {
    try {
      const outcome = await saveSettings.mutateAsync(patch);
      if (showApply) showOutcome(outcome);
      return true;
    } catch (e) {
      showError(settingsSaveMessage(e));
      return false;
    }
  };

  const savePrefsPatch = async (patch: Partial<NonNullable<typeof prefs>>): Promise<boolean> => {
    if (!prefs) return false;
    try {
      await desktopMut.mutateAsync(() => desktopApi.preferences({ ...prefs, ...patch }));
      return true;
    } catch (e) {
      showError(errorMessage(e));
      return false;
    }
  };

  const portDirty = Boolean(settings && portDraft !== String(settings.controller_port));
  const coreStarting = status?.core === "Starting" || saveSettings.isPending;

  const commitDelayUrl = () => {
    if (!settings) return;
    const trimmed = urlDraft.trim();
    if (!trimmed) {
      setUrlDraft(settings.delay_test_url);
      setUrlErr("");
      return;
    }
    let valid = false;
    try {
      valid = ["http:", "https:"].includes(new URL(trimmed).protocol);
    } catch {
      valid = false;
    }
    if (!valid) {
      setUrlErr(t("network.invalidDelayUrl"));
      return;
    }
    setUrlErr("");
    if (trimmed !== settings.delay_test_url) {
      void saveSettingsPatch({ delay_test_url: trimmed }).then((ok) => {
        if (ok) {
          Toast.success({ content: t("network.delayUrlUpdated"), duration: 1.5, showClose: false });
        }
      });
    }
  };

  const commitSysPort = async () => {
    if (!managed) return;
    const p = Number(sysPortDraft);
    if (sysPortDraft === "" || p === managed.port) {
      setSysPortDraft(managed.port);
      return;
    }
    if (!Number.isInteger(p) || p < 1 || p > 65535) {
      showError(t("errors.portRange"));
      setSysPortDraft(managed.port);
      return;
    }
    try {
      await desktopMut.mutateAsync(() => desktopApi.setProxyPort(p));
      Toast.success({ content: t("general.sysPortUpdated"), duration: 1.6, showClose: false });
    } catch (e) {
      showError(errorMessage(e));
      setSysPortDraft(managed.port);
    }
  };

  const savePort = async () => {
    if (!settings) return;
    const p = Number(portDraft);
    if (!Number.isInteger(p) || p < 1 || p > 65535) {
      setPortErr(t("errors.portRange"));
      return;
    }
    const conflict = listeners.find((l) => l.port === p);
    if (conflict) {
      setPortErr(t("network.portConflict", { port: p, name: conflict.name }));
      return;
    }
    setPortErr("");
    const ok = await saveSettingsPatch({ controller_port: p }, true);
    if (ok) {
      Toast.success({ content: t("network.portUpdated"), duration: 1.6, showClose: false });
    }
  };

  const taskbar = prefs?.taskbar_status;
  const pinnedId =
    taskbar && typeof taskbar.mode === "object" ? taskbar.mode.Fixed : null;
  const taskbarCandidates = activeListeners.length > 0 ? activeListeners : listeners;
  const modeVal =
    pinnedId && taskbarCandidates.some((l) => l.id === pinnedId) ? "fixed" : "rotate";
  const connectionMode = desktop?.connection ?? null;

  const baseDelayIntervals = [
    { value: 0, label: t("network.delayIntervalOff") },
    { value: 5, label: t("network.delayIntervalEveryMins", { mins: 5 }) },
    { value: 10, label: t("network.delayIntervalEveryMins", { mins: 10 }) },
    { value: 30, label: t("network.delayIntervalEveryMins", { mins: 30 }) },
  ];
  const curDelayMins = settings?.delay_test_interval_mins;
  const delayIntervalOptions =
    curDelayMins != null && !baseDelayIntervals.some((o) => o.value === curDelayMins)
      ? [...baseDelayIntervals, { value: curDelayMins, label: t("network.delayIntervalEveryMins", { mins: curDelayMins }) }]
      : baseDelayIntervals;

  return (
    <PageFrame
      title={
        <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
          <Typography.Title heading={3} style={{ margin: 0, lineHeight: 1.25 }}>
            {t("pageTitle")}
          </Typography.Title>
        </div>
      }
      maxWidth={820}
      scrollable={false}
      toolbar={
        <Tabs
          type="line"
          activeKey={activeTab}
          onChange={(k) => setSearchParams({ tab: k })}
          contentStyle={{ display: "none" }}
        >
          <Tabs.TabPane tab={t("tabs.general")} itemKey="general" />
          <Tabs.TabPane tab={t("tabs.network")} itemKey="network" />
          {processRoutingSupported && <Tabs.TabPane tab={t("tabs.procroute")} itemKey="procroute" />}
          <Tabs.TabPane tab={t("tabs.about")} itemKey="about" />
        </Tabs>
      }
    >
      <div
        style={{ flex: 1, minHeight: 0, overflowY: "auto", paddingInlineEnd: 4, paddingBottom: 12 }}
      >
        {activeTab === "general" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 18 }}>
            <SettingsSection title={t("general.sysProxySection")}>
              {[
                <SettingsRow
                  key="sys-port"
                  label={t("general.sysPortLabel")}
                  hint={t("general.sysPortHint")}
                >
                  <InputNumber
                    aria-label={t("general.sysPortLabel")}
                    style={{ width: 130 }}
                    min={1}
                    max={65535}
                    hideButtons
                    disabled={!managed}
                    value={sysPortDraft}
                    onChange={(v) => setSysPortDraft(v)}
                    onBlur={() => void commitSysPort()}
                    onEnterPress={() => void commitSysPort()}
                  />
                </SettingsRow>,
                <SettingsRow key="sys-lan" label={t("general.sysLanLabel")}>
                  <Switch
                    aria-label={t("general.sysLanLabel")}
                    disabled={!managed}
                    checked={sysAllowLan}
                    onChange={(v) => {
                      void desktopMut
                        .mutateAsync(() => desktopApi.setProxyLan(v))
                        .catch((e) => showError(errorMessage(e)));
                    }}
                  />
                </SettingsRow>,
                <SettingsRow key="sys-rules" label={t("general.sysRulesLabel")} hint={t("general.sysRulesHint")}>
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 10 }}>
                    <span style={{ fontSize: 12.5, color: "#647082" }}>
                      {t("general.sysRulesCount", { count: managed?.routing?.rules.length ?? 0 })}
                    </span>
                    <Button size="small" disabled={!managed} onClick={() => setEditingSysRules(true)}>
                      {t("general.editRules")}
                    </Button>
                  </div>
                </SettingsRow>,
              ]}
            </SettingsSection>

            <SettingsSection title={t("general.startupSection")}>
              {[
                <SettingsRow key="language" label={t("language.label")}>
                  <Select
                    style={{ width: 200 }}
                    value={prefs?.language ?? "Auto"}
                    onChange={(v) => {
                      const nextLang = v as Language;
                      void desktopMut
                        .mutateAsync(() => desktopApi.setLanguage(nextLang))
                        .then((resolved) => {
                          if (isResolvedLanguage(resolved)) {
                            return syncResolvedLanguage(resolved);
                          }
                        })
                        .catch((e) => showError(errorMessage(e)));
                    }}
                    optionList={[
                      { value: "Auto", label: t("language.auto") },
                      { value: "EnUs", label: t("language.enUs") },
                      { value: "RuRu", label: t("language.ruRu") },
                      { value: "ZhCn", label: t("language.zhCn") },
                      { value: "FaIr", label: t("language.faIr") },
                      { value: "TtRu", label: t("language.ttRu") },
                      { value: "IdId", label: t("language.idId") },
                      { value: "Ar", label: t("language.ar") },
                      { value: "KoKr", label: t("language.koKr") },
                      { value: "TrTr", label: t("language.trTr") },
                      { value: "DeDe", label: t("language.deDe") },
                      { value: "EsEs", label: t("language.esEs") },
                      { value: "JaJp", label: t("language.jaJp") },
                      { value: "ZhTw", label: t("language.zhTw") },
                      { value: "PtBr", label: t("language.ptBr") },
                    ]}
                  />
                </SettingsRow>,
                <SettingsRow
                  key="autostart"
                  label={t("general.autostartLabel")}
                  hint={t("general.autostartHint")}
                  description={appTranslocated ? t("general.translocatedHint") : undefined}
                >
                  <Switch
                    aria-label={t("general.autostartLabel")}
                    disabled={appTranslocated}
                    checked={settings?.autostart ?? false}
                    onChange={(v) => {
                      void saveSettingsPatch({ autostart: v }).then((ok) => {
                        if (ok) {
                          Toast.success({
                            content: t("general.autostartSaved"),
                            duration: 1.5,
                            showClose: false,
                          });
                        }
                      });
                    }}
                  />
                </SettingsRow>,
                <SettingsRow
                  key="tray"
                  label={t("general.closeWindowLabel")}
                  description={!trayAvailable ? t("general.trayUnavailableHint") : undefined}
                >
                  <Select
                    style={{ width: 150 }}
                    disabled={!trayAvailable}
                    value={trayAvailable && prefs?.close_to_tray ? "tray" : "exit"}
                    onChange={(v) => void savePrefsPatch({ close_to_tray: v === "tray" })}
                    optionList={[
                      { value: "tray", label: t("general.closeToTray") },
                      { value: "exit", label: t("general.closeToExit") },
                    ]}
                  />
                </SettingsRow>,
              ]}
            </SettingsSection>

            {showMenubarSection && (
              <SettingsSection title={t("general.menubarSection")}>
                {[
                  <SettingsRow
                    key="menubar-speed"
                    label={t("general.menubarSpeedLabel")}
                    hint={t("general.menubarSpeedHint")}
                  >
                    <Switch
                      aria-label={t("general.menubarSpeedLabel")}
                      checked={prefs?.menubar_speed ?? false}
                      onChange={(v) => void savePrefsPatch({ menubar_speed: v })}
                    />
                  </SettingsRow>,
                ]}
              </SettingsSection>
            )}

            {showTaskbarSection && (
            <SettingsSection title={t("general.taskbarSection")}>
              {[
                <SettingsRow
                  key="taskbar"
                  label={t("general.taskbarLabel")}
                  hint={t("general.taskbarHint")}
                  description={
                    desktop && !desktop.taskbar_status_supported
                      ? t("general.taskbarUnsupported")
                      : undefined
                  }
                  below={
                    taskbar?.enabled && desktop?.taskbar_status_supported ? (
                      <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                        <div style={{ display: "flex", gap: 10, flexWrap: "wrap" }}>
                          <Select
                            style={{ width: 120 }}
                            value={taskbar.traffic}
                            onChange={(v) =>
                              void savePrefsPatch({
                                taskbar_status: {
                                  ...taskbar,
                                  traffic: v as TaskbarTraffic,
                                },
                              })
                            }
                            optionList={[
                              { value: "Values", label: t("general.taskbarTrafficValues") },
                              { value: "Chart", label: t("general.taskbarTrafficChart") },
                            ]}
                          />
                          <Select
                            style={{ width: 120 }}
                            value={modeVal}
                            onChange={(v) => {
                              const first = taskbarCandidates[0]?.id;
                              const nextMode: TaskbarStatusMode =
                                v === "fixed" && first ? { Fixed: first } : "Rotate";
                              void savePrefsPatch({
                                taskbar_status: { ...taskbar, mode: nextMode },
                              });
                            }}
                            optionList={[
                              { value: "rotate", label: t("general.taskbarModeRotate") },
                              { value: "fixed", label: t("general.taskbarModeFixed") },
                            ]}
                          />
                          {modeVal === "fixed" && (
                            <Select
                              style={{ width: 170 }}
                              value={pinnedId ?? taskbarCandidates[0]?.id}
                              onChange={(v) =>
                                void savePrefsPatch({
                                  taskbar_status: {
                                    ...taskbar,
                                    mode: { Fixed: String(v) },
                                  },
                                })
                              }
                              optionList={taskbarCandidates.map((l) => ({
                                value: l.id,
                                label: t("general.taskbarListenerOption", { name: l.name, port: l.port }),
                              }))}
                            />
                          )}
                        </div>
                        {connectionMode && (
                          <Typography.Text type="tertiary" size="small">
                            {connectionMode === "System"
                              ? t("general.taskbarPrioritySystem")
                              : t("general.taskbarPriorityTun")}
                          </Typography.Text>
                        )}
                      </div>
                    ) : null
                  }
                >
                  <Switch
                    aria-label={t("general.taskbarLabel")}
                    disabled={desktop ? !desktop.taskbar_status_supported : false}
                    checked={taskbar?.enabled ?? false}
                    onChange={(v) =>
                      taskbar &&
                      void savePrefsPatch({
                        taskbar_status: { ...taskbar, enabled: v },
                      })
                    }
                  />
                </SettingsRow>,
              ]}
            </SettingsSection>
            )}
          </div>
        )}

        {activeTab === "network" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 18 }}>
            <SettingsSection title={t("network.delaySection")}>
              {[
                <SettingsRow
                  key="interval"
                  label={t("network.autoDelayLabel")}
                  hint={t("network.autoDelayHint")}
                >
                  <Select
                    style={{ width: 160 }}
                    value={settings?.delay_test_interval_mins ?? 0}
                    onChange={(v) =>
                      void saveSettingsPatch({
                        delay_test_interval_mins: Number(v) > 0 ? Number(v) : null,
                      })
                    }
                    optionList={delayIntervalOptions}
                  />
                </SettingsRow>,
                <SettingsRow
                  key="url"
                  label={t("network.delayUrlLabel")}
                  below={
                    urlErr ? <InlineAlert type="danger" description={urlErr} /> : undefined
                  }
                >
                  <Input
                    style={{ width: 320 }}
                    value={urlDraft}
                    validateStatus={urlErr ? "error" : "default"}
                    placeholder={settings?.delay_test_url}
                    onChange={(v) => {
                      setUrlDraft(v);
                      if (urlErr) setUrlErr("");
                    }}
                    onEnterPress={(e) => {
                      commitDelayUrl();
                      (e.target as HTMLInputElement)?.blur?.();
                    }}
                    onBlur={commitDelayUrl}
                  />
                </SettingsRow>,
              ]}
            </SettingsSection>

            <NodeMonitorSection
              savePatch={(patch) => saveSettingsPatch(patch)}
            />

            {model && <DnsDiversion model={model} status={status} busy={saveSettings.isPending || coreStarting}
              describeError={settingsSaveMessage}
              save={async profile => {
                const result = await saveSettings.mutateAsync({dns_protection: profile});
                showOutcome(result);
                return result;
              }}/>}
            <SettingsSection title={t("network.coreSection")}>
              {[
                tunSupported && <SettingsRow key="dns-mode" label={t("network.dnsModeLabel")}
                  hint={t("network.dnsModeHint")}>
                  <Select aria-label={t("network.dnsModeLabel")} style={{ width: 160 }} disabled={!settings || coreStarting}
                    value={settings?.dns_mode ?? "FakeIp"}
                    optionList={[{ value: "FakeIp", label: t("network.dnsFakeIp") }, { value: "System", label: t("network.dnsSystem") }]}
                    onChange={(v) => void saveSettingsPatch({ dns_mode: v === "System" ? "System" : "FakeIp" }, true)} />
                </SettingsRow>,
                <SettingsRow key="bin" label={t("network.bundledCoreLabel")}>
                  <Typography.Text type="secondary">{t("network.bundledCoreValue")}</Typography.Text>
                </SettingsRow>,
                <SettingsRow
                  key="port"
                  label={t("network.controllerPortLabel")}
                  hint={t("network.controllerPortHint")}
                  below={
                    portErr ? (
                      <InlineAlert type="danger" description={portErr} />
                    ) : portDirty ? (
                      <InlineAlert
                        type="warning"
                        description={t("network.controllerPortRestartWarn")}
                      />
                    ) : undefined
                  }
                >
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                    <Input
                      type="number"
                      style={{ width: 130 }}
                      value={portDraft}
                      validateStatus={portErr ? "error" : "default"}
                      onChange={(v) => {
                        setPortDraft(v);
                        setPortErr("");
                      }}
                      onEnterPress={() => {
                        if (portDirty && !coreStarting) void savePort();
                      }}
                    />
                    {portDirty && (
                      <>
                        <Button
                          size="small"
                          disabled={coreStarting}
                          onClick={() => {
                            if (settings) setPortDraft(String(settings.controller_port));
                            setPortErr("");
                          }}
                        >
                          {t("network.cancelPort")}
                        </Button>
                        <Button
                          size="small"
                          theme="solid"
                          type="primary"
                          loading={coreStarting}
                          onClick={() => void savePort()}
                        >
                          {t("network.saveAndRestart")}
                        </Button>
                      </>
                    )}
                  </div>
                </SettingsRow>,
                <SettingsRow key="log" label={t("network.logLabel")}>
                  <Button
                    onClick={() => openLogDir.mutate()}
                  >
                    {t("network.openLogDir")}
                  </Button>
                </SettingsRow>,
              ]}
            </SettingsSection>
          </div>
        )}

        {activeTab === "procroute" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 18 }}>
            <SettingsSection title={t("procroute.promptsSection")}>
              {[
                guardSupported && (
                  <SettingsRow
                    key="exit-prompt"
                    label={t("procroute.exitPromptLabel")}
                    hint={t("procroute.exitPromptHint")}
                  >
                    <Switch
                      aria-label={t("procroute.exitPromptLabel")}
                      checked={model?.process_routing.exit_prompt ?? true}
                      onChange={(v) => setExitPrompt.mutate(v)}
                    />
                  </SettingsRow>
                ),
                <SettingsRow
                  key="ai-reset"
                  label={t("procroute.appResetPromptLabel")}
                  hint={t("procroute.appResetPromptHint")}
                >
                  <Switch
                    aria-label={t("procroute.appResetPromptLabel")}
                    checked={!(prefs?.skip_app_reset_prompt ?? false)}
                    onChange={(v) => void savePrefsPatch({ skip_app_reset_prompt: !v })}
                  />
                </SettingsRow>,
              ]}
            </SettingsSection>

            <SettingsSection title={t("procroute.serviceSection")}>
              {[
                <SettingsRow key="service" label={t("procroute.serviceStatusLabel")}>{serviceLabel(procStatus?.component)}</SettingsRow>,
                <SettingsRow key="tun" label={t("procroute.tunLabel")}>{tunLabel(procStatus)}</SettingsRow>,
                guardSupported && <SettingsRow key="guard" label={t("procroute.guardLabel")}>{guardLabel(procStatus?.guard_state)}</SettingsRow>,
                guardSupported && <SettingsRow
                  key="cleanup"
                  label={t("procroute.cleanupLabel")}
                  description={t("procroute.cleanupDesc")}
                >
                  <Button
                    type="warning"
                    theme="light"
                    loading={cleanupRules.isPending}
                    onClick={() => setConfirmAction("cleanup")}
                  >
                    {t("procroute.cleanupBtn")}
                  </Button>
                </SettingsRow>,
                processRoutingSupported && <SettingsRow
                  key="uninstall"
                  label={t("procroute.uninstallLabel")}
                  description={t("procroute.uninstallDesc")}
                >
                  <Button
                    type="danger"
                    theme="light"
                    loading={uninstallComp.isPending}
                    disabled={!procStatus || procStatus.component === "NotInstalled"}
                    onClick={() => setConfirmAction("uninstall")}
                  >
                    {t("procroute.uninstallBtn")}
                  </Button>
                </SettingsRow>,
              ]}
            </SettingsSection>
          </div>
        )}

        {activeTab === "about" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 18 }}>
            <UpdateSection />

            <SettingsSection title={t("about.supportSection")}>
              {[
                <SettingsRow
                  key="diag"
                  label={t("about.diagnosticsLabel")}
                  hint={t("about.diagnosticsHint")}
                >
                  <Button
                    icon={rtl ? <IconChevronLeft /> : <IconChevronRight />}
                    iconPosition="right"
                    onClick={() => navigate("/diagnostics")}
                  >
                    {t("about.openBtn")}
                  </Button>
                </SettingsRow>,
                <SettingsRow key="web" label={t("about.websiteLabel")} description="www.routa.cn">
                  <Button
                    icon={<IconExternalOpen />}
                    iconPosition="right"
                    onClick={() =>
                      void commands.openProjectLink("Website").then((r) => {
                        if (r.status === "error") showError(errorMessage(r.error));
                      })
                    }
                  >
                    {t("about.openBtn")}
                  </Button>
                </SettingsRow>,
                <SettingsRow
                  key="gh"
                  label="GitHub"
                  description="github.com/c0010c/Routa"
                >
                  <Button
                    icon={<IconExternalOpen />}
                    iconPosition="right"
                    onClick={() =>
                      void commands.openProjectLink("GitHub").then((r) => {
                        if (r.status === "error") showError(errorMessage(r.error));
                      })
                    }
                  >
                    {t("about.openBtn")}
                  </Button>
                </SettingsRow>,
              ]}
            </SettingsSection>
          </div>
        )}
      </div>

      {confirmAction === "cleanup" && (
        <ConfirmDeleteModal
          visible
          title={t("procroute.cleanupModalTitle")}
          confirmLabel={t("procroute.cleanupModalConfirm")}
          danger
          loading={cleanupRules.isPending}
          text={t("procroute.cleanupModalText")}
          warningNote={t("procroute.cleanupModalWarning")}
          onConfirm={async () => {
            await cleanupRules.mutateAsync();
            Toast.success({ content: t("procroute.cleanupSuccess"), duration: 1.8, showClose: false });
            setConfirmAction(null);
          }}
          onCancel={() => setConfirmAction(null)}
        />
      )}

      {editingSysRules && managed && (
        <ListenerRulesModal listener={managed} onClose={() => setEditingSysRules(false)} />
      )}

      {confirmAction === "uninstall" && (
        <ConfirmDeleteModal
          visible
          title={t("procroute.uninstallModalTitle")}
          confirmLabel={t("procroute.uninstallBtn")}
          loading={uninstallComp.isPending}
          text={t("procroute.uninstallModalText")}
          onConfirm={async () => {
            await uninstallComp.mutateAsync();
            Toast.success({ content: t("procroute.uninstallSuccess"), duration: 1.8, showClose: false });
            setConfirmAction(null);
          }}
          onCancel={() => setConfirmAction(null)}
        />
      )}
    </PageFrame>
  );
}
