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
import { IconChevronRight, IconExternalOpen } from "@douyinfe/semi-icons";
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
import { errorMessage, useModel, useOpenLogDir, useStatus } from "../api/client";
import { desktopApi, useDesktopMutation, useDesktopState } from "../api/desktop";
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
                label={`${typeof label === "string" ? label : "设置项"}说明`}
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
        label: `${n.name} · 手动`,
      })),
    ];
  }, [model]);

  if (!nm || !model) return null;

  const selectedKeys = expandMembers(model, nm.members).map(nodeKey);
  const monitorTargets = status?.monitor.targets ?? [];
  const monSummary = summarizeMonitorTargets(monitorTargets);
  const shownTargets = showAll ? monitorTargets : monitorTargets.slice(0, 5);

  const baseIntervals = [
    { value: 60, label: "1 分钟" },
    { value: 300, label: "5 分钟" },
    { value: 600, label: "10 分钟" },
    { value: 1800, label: "30 分钟" },
  ];
  const intervalOptions = baseIntervals.some((o) => o.value === nm.interval_secs)
    ? baseIntervals
    : [
        ...baseIntervals,
        {
          value: nm.interval_secs,
          label:
            nm.interval_secs < 60
              ? `${nm.interval_secs} 秒`
              : `${Math.round(nm.interval_secs / 60)} 分钟`,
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
      Toast.warning({ content: "延迟上限需在 1–60000 ms 之间，留空表示不限", duration: 2 });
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
      Toast.success({ content: "已完成一轮节点监测探测", duration: 1.6, showClose: false });
    } finally {
      setProbing(false);
    }
  };

  return (
    <SettingsSection
      title="节点监测"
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
                  ? "尚未选择监测节点"
                  : monSummary.ok === 0 && monSummary.pending === 0 && monSummary.down === 0
                    ? `等待探测（共 ${monitorTargets.length} 个节点）`
                    : [
                        `${monSummary.ok} 正常`,
                        monSummary.pending > 0 ? `${monSummary.pending} 待确认` : null,
                        monSummary.down > 0 ? `${monSummary.down} 不可用` : null,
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
                {probing ? "探测中…" : "立即探测"}
              </Button>
            </div>

            {shownTargets.length > 0 && (
              <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                {shownTargets.map((t) => {
                  const display = describeMonitorTarget(t, nm.fail_threshold);
                  return (
                    <div
                      key={t.proxy}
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
                      <span style={{ fontWeight: 500 }}>{t.label}</span>
                      <Typography.Text type="tertiary" size="small" style={{ flex: 1 }}>
                        {t.used_by.join(" · ")}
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
                    {showAll ? "收起" : `查看全部 ${monitorTargets.length} 个`}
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
          label="节点监测"
          hint="定时探测节点，不可用时发送系统通知"
        >
          <Switch
            aria-label="节点监测"
            checked={nm.enabled}
            onChange={(v) => void handleToggleEnable(v)}
          />
        </SettingsRow>,
        nm.enabled ? (
          <SettingsRow
            key="mon-members"
            label={`监测节点（${monitorTargets.length}）`}
            below={
              <Select
                multiple
                filter
                style={{ width: "100%" }}
                placeholder="选择需要定时监测的节点"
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
          <SettingsRow key="mon-interval" label="探测间隔">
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
            label="判定为不可用"
            hint="连续失败达到次数才通知，避免偶发抖动误报"
          >
            <Select
              style={{ width: 160 }}
              value={nm.fail_threshold}
              onChange={(v) =>
                void savePatch({ node_monitor: { ...nm, fail_threshold: Number(v) } })
              }
              optionList={[
                { value: 1, label: "失败 1 次即通知" },
                { value: 2, label: "连续失败 2 次" },
                { value: 3, label: "连续失败 3 次" },
                { value: 5, label: "连续失败 5 次" },
              ]}
            />
          </SettingsRow>
        ) : null,
        nm.enabled ? (
          <SettingsRow
            key="mon-limit"
            label="延迟上限"
            hint="超过上限也算异常；留空只检查能否连通"
          >
            <Input
              type="number"
              placeholder="不限"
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
            label="恢复时通知"
            hint="不可用的节点重新连通后再通知一次"
          >
            <Switch
              aria-label="恢复时通知"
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
  const qc = useQueryClient();
  const { data: update } = useUpdate();
  const { showError } = useApplyResult();
  const [checking, setChecking] = useState(false);
  const [installing, setInstalling] = useState(false);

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
    ? "已是最新版本"
    : st.kind === "Unsupported"
      ? "当前为开发版或解压版，不支持自动更新"
      : st.kind === "Checking"
        ? "正在检查新版本…"
        : st.kind === "Downloading"
          ? `正在下载 v${st.version}${dlPct != null ? ` (${dlPct}%)` : "…"}`
          : st.kind === "Failed"
            ? `检查更新失败：${st.message}`
            : `v${st.version} 已就绪（也可在顶部标题栏一键升级）`;

  return (
    <SettingsSection
      title="更新"
      action={
        <InfoButton
          label="查看自动更新说明"
          content="仅安装版（NSIS）支持自动更新；安装前会校验签名"
        />
      }
    >
      {[
        <SettingsRow key="ver" label={`当前版本 v${appVersion}`} description={desc}>
          <Button
            loading={busy && st?.kind !== "Ready"}
            disabled={unsupported}
            onClick={async () => {
              setChecking(true);
              try {
                const view = await checkUpdate();
                void qc.invalidateQueries({ queryKey: ["update"] });
                if (view.state.kind === "Idle") {
                  Toast.info({ content: "当前已是最新版本", duration: 1.6, showClose: false });
                } else if (view.state.kind === "Ready" || view.state.kind === "Downloading") {
                  Toast.success({
                    content: `发现新版本 v${view.state.version}`,
                    duration: 1.8,
                    showClose: false,
                  });
                } else if (view.state.kind === "Failed") {
                  showError(`检查更新失败：${view.state.message}`);
                }
              } catch (e) {
                showError(errorMessage(e));
              } finally {
                setChecking(false);
              }
            }}
          >
            检查更新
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
              立即升级
            </Button>
          )}
        </SettingsRow>,
      ]}
    </SettingsSection>
  );
}

export function SettingsPage() {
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
      setUrlErr("请输入有效的 http:// 或 https:// 测速地址");
      return;
    }
    setUrlErr("");
    if (trimmed !== settings.delay_test_url) {
      void saveSettingsPatch({ delay_test_url: trimmed }).then((ok) => {
        if (ok) {
          Toast.success({ content: "测速 URL 已更新", duration: 1.5, showClose: false });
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
      showError("端口必须在 1–65535 之间");
      setSysPortDraft(managed.port);
      return;
    }
    try {
      await desktopMut.mutateAsync(() => desktopApi.setProxyPort(p));
      Toast.success({ content: "系统代理端口已更新", duration: 1.6, showClose: false });
    } catch (e) {
      showError(errorMessage(e));
      setSysPortDraft(managed.port);
    }
  };

  const savePort = async () => {
    if (!settings) return;
    const p = Number(portDraft);
    if (!Number.isInteger(p) || p < 1 || p > 65535) {
      setPortErr("端口必须在 1–65535 之间");
      return;
    }
    const conflict = listeners.find((l) => l.port === p);
    if (conflict) {
      setPortErr(`控制端口 ${p} 与代理「${conflict.name}」冲突`);
      return;
    }
    setPortErr("");
    const ok = await saveSettingsPatch({ controller_port: p }, true);
    if (ok) {
      Toast.success({ content: "控制端口已更新", duration: 1.6, showClose: false });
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
    { value: 0, label: "关闭" },
    { value: 5, label: "每 5 分钟" },
    { value: 10, label: "每 10 分钟" },
    { value: 30, label: "每 30 分钟" },
  ];
  const curDelayMins = settings?.delay_test_interval_mins;
  const delayIntervalOptions =
    curDelayMins != null && !baseDelayIntervals.some((o) => o.value === curDelayMins)
      ? [...baseDelayIntervals, { value: curDelayMins, label: `每 ${curDelayMins} 分钟` }]
      : baseDelayIntervals;

  return (
    <PageFrame
      title={
        <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
          <Typography.Title heading={3} style={{ margin: 0, lineHeight: 1.25 }}>
            设置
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
          <Tabs.TabPane tab="常规" itemKey="general" />
          <Tabs.TabPane tab="网络与内核" itemKey="network" />
          <Tabs.TabPane tab="进程分流" itemKey="procroute" />
          <Tabs.TabPane tab="关于" itemKey="about" />
        </Tabs>
      }
    >
      <div
        style={{ flex: 1, minHeight: 0, overflowY: "auto", paddingRight: 4, paddingBottom: 12 }}
      >
        {activeTab === "general" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 18 }}>
            <SettingsSection title="系统代理">
              {[
                <SettingsRow
                  key="sys-port"
                  label="系统代理端口"
                  hint="系统代理和 TUN 使用的本地混合端口（HTTP + SOCKS5），不会出现在「代理」页"
                >
                  <InputNumber
                    aria-label="系统代理端口"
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
                <SettingsRow key="sys-rules" label="分流规则" hint="仅在「规则」模式下生效">
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 10 }}>
                    <span style={{ fontSize: 12.5, color: "#647082" }}>
                      {managed?.routing?.rules.length ?? 0} 条规则
                    </span>
                    <Button size="small" disabled={!managed} onClick={() => setEditingSysRules(true)}>
                      编辑规则
                    </Button>
                  </div>
                </SettingsRow>,
              ]}
            </SettingsSection>

            <SettingsSection title="启动与窗口">
              {[
                <SettingsRow
                  key="autostart"
                  label="开机自启"
                  hint="登录 Windows 后自动启动 Routa"
                >
                  <Switch
                    aria-label="开机自启"
                    checked={settings?.autostart ?? false}
                    onChange={(v) => {
                      void saveSettingsPatch({ autostart: v }).then((ok) => {
                        if (ok) {
                          Toast.success({
                            content: "已保存开机自启设置",
                            duration: 1.5,
                            showClose: false,
                          });
                        }
                      });
                    }}
                  />
                </SettingsRow>,
                <SettingsRow
                  key="autoconnect"
                  label="启动后自动连接"
                  hint="启动时自动恢复上次选择的节点和接管方式"
                >
                  <Switch
                    aria-label="启动后自动连接"
                    checked={prefs?.auto_connect ?? false}
                    onChange={(v) => {
                      void savePrefsPatch({ auto_connect: v }).then((ok) => {
                        if (ok) {
                          Toast.success({
                            content: "已保存启动连接设置",
                            duration: 1.5,
                            showClose: false,
                          });
                        }
                      });
                    }}
                  />
                </SettingsRow>,
                <SettingsRow key="tray" label="关闭窗口时">
                  <Select
                    style={{ width: 150 }}
                    value={prefs?.close_to_tray ? "tray" : "exit"}
                    onChange={(v) => void savePrefsPatch({ close_to_tray: v === "tray" })}
                    optionList={[
                      { value: "tray", label: "最小化到托盘" },
                      { value: "exit", label: "退出程序" },
                    ]}
                  />
                </SettingsRow>,
              ]}
            </SettingsSection>

            <SettingsSection title="任务栏">
              {[
                <SettingsRow
                  key="taskbar"
                  label="任务栏状态栏"
                  hint="在 Windows 11 托盘旁显示实时速率、节点与延迟，空间不足时自动隐藏"
                  description={
                    desktop && !desktop.taskbar_status_supported
                      ? "当前系统环境不支持嵌入任务栏状态栏"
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
                              { value: "Values", label: "数值" },
                              { value: "Chart", label: "折线图" },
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
                              { value: "rotate", label: "轮播" },
                              { value: "fixed", label: "固定" },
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
                                label: `${l.name}（${l.port}）`,
                              }))}
                            />
                          )}
                        </div>
                        {connectionMode && (
                          <Typography.Text type="tertiary" size="small">
                            已开启{connectionMode === "System" ? "系统代理" : "TUN"}
                            ，状态栏优先显示接管流量
                          </Typography.Text>
                        )}
                      </div>
                    ) : null
                  }
                >
                  <Switch
                    aria-label="任务栏状态栏"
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
          </div>
        )}

        {activeTab === "network" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 18 }}>
            <SettingsSection title="测速">
              {[
                <SettingsRow
                  key="interval"
                  label="自动测速"
                  hint="按间隔自动对所有出口测量延迟"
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
                  label="测速 URL"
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
            <SettingsSection title="内核">
              {[
                procStatus && procStatus.guard_state !== "Unsupported" && <SettingsRow key="dns-mode" label="TUN DNS 模式"
                  hint="系统 DNS 会向本地 DNS 服务器发送查询，包括防泄漏应用访问的域名。">
                  <Select aria-label="TUN DNS 模式" style={{ width: 160 }} disabled={!settings || coreStarting}
                    value={settings?.dns_mode ?? "FakeIp"}
                    optionList={[{ value: "FakeIp", label: "Fake-IP（默认）" }, { value: "System", label: "系统 DNS" }]}
                    onChange={(v) => void saveSettingsPatch({ dns_mode: v === "System" ? "System" : "FakeIp" }, true)} />
                </SettingsRow>,
                <SettingsRow key="bin" label="内置 mihomo">
                  <Typography.Text type="secondary">v1.19.33 · 随 Routa 提供</Typography.Text>
                </SettingsRow>,
                <SettingsRow
                  key="port"
                  label="控制端口"
                  hint="mihomo RESTful 控制接口监听端口（127.0.0.1），默认 9090"
                  below={
                    portErr ? (
                      <InlineAlert type="danger" description={portErr} />
                    ) : portDirty ? (
                      <InlineAlert
                        type="warning"
                        description="保存修改后 mihomo 内核将自动重启（现有代理连接会短暂重连）；若有外部面板连接旧端口需同步调整。"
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
                          取消
                        </Button>
                        <Button
                          size="small"
                          theme="solid"
                          type="primary"
                          loading={coreStarting}
                          onClick={() => void savePort()}
                        >
                          保存并重启
                        </Button>
                      </>
                    )}
                  </div>
                </SettingsRow>,
                <SettingsRow key="log" label="日志">
                  <Button
                    onClick={() => openLogDir.mutate()}
                  >
                    打开日志目录
                  </Button>
                </SettingsRow>,
              ]}
            </SettingsSection>
          </div>
        )}

        {activeTab === "procroute" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 18 }}>
            <SettingsSection title="确认提示">
              {[
                <SettingsRow
                  key="exit-prompt"
                  label="退出时提示"
                  hint="退出 Routa 时，询问是否为本次退出解除阻断"
                >
                  <Switch
                    aria-label="退出时提示"
                    checked={model?.process_routing.exit_prompt ?? true}
                    onChange={(v) => setExitPrompt.mutate(v)}
                  />
                </SettingsRow>,
                <SettingsRow
                  key="ai-reset"
                  label="应用断开连接前提示"
                  hint="开启、关闭代理或换节点会断开运行中应用的现有连接，操作前先询问"
                >
                  <Switch
                    aria-label="应用断开连接前提示"
                    checked={!(prefs?.skip_app_reset_prompt ?? false)}
                    onChange={(v) => void savePrefsPatch({ skip_app_reset_prompt: !v })}
                  />
                </SettingsRow>,
              ]}
            </SettingsSection>

            <SettingsSection title="服务组件">
              {[
                <SettingsRow key="service" label="服务状态">{serviceLabel(procStatus?.component)}</SettingsRow>,
                <SettingsRow key="tun" label="TUN 网卡">{tunLabel(procStatus)}</SettingsRow>,
                <SettingsRow key="guard" label="系统级阻断">{guardLabel(procStatus?.guard_state)}</SettingsRow>,
                procStatus && procStatus.guard_state !== "Unsupported" && <SettingsRow
                  key="cleanup"
                  label="清理残留阻断规则"
                  description="解除系统防火墙中所有 Routa 阻断规则，被保护程序将立即恢复直接联网。"
                >
                  <Button
                    type="warning"
                    theme="light"
                    loading={cleanupRules.isPending}
                    onClick={() => setConfirmAction("cleanup")}
                  >
                    清理规则
                  </Button>
                </SettingsRow>,
                procStatus && procStatus.guard_state !== "Unsupported" && <SettingsRow
                  key="uninstall"
                  label="卸载组件"
                  description="停止并删除分流服务，需要管理员授权。"
                >
                  <Button
                    type="danger"
                    theme="light"
                    loading={uninstallComp.isPending}
                    disabled={procStatus?.component === "NotInstalled"}
                    onClick={() => setConfirmAction("uninstall")}
                  >
                    卸载
                  </Button>
                </SettingsRow>,
              ]}
            </SettingsSection>
          </div>
        )}

        {activeTab === "about" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 18 }}>
            <UpdateSection />

            <SettingsSection title="支持">
              {[
                <SettingsRow
                  key="diag"
                  label="故障诊断"
                  hint="查看内核、监听端口、系统代理和服务组件状态"
                >
                  <Button
                    icon={<IconChevronRight />}
                    iconPosition="right"
                    onClick={() => navigate("/diagnostics")}
                  >
                    打开
                  </Button>
                </SettingsRow>,
                <SettingsRow key="web" label="官网" description="www.routa.cn">
                  <Button
                    icon={<IconExternalOpen />}
                    iconPosition="right"
                    onClick={() =>
                      void commands.openProjectLink("Website").then((r) => {
                        if (r.status === "error") showError(r.error);
                      })
                    }
                  >
                    打开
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
                        if (r.status === "error") showError(r.error);
                      })
                    }
                  >
                    打开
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
          title="清理残留阻断规则？"
          confirmLabel="确认清理并放行"
          danger
          loading={cleanupRules.isPending}
          text="将移除系统防火墙中所有由 Routa 写入的断网阻断规则（可能需要管理员授权）。"
          warningNote="清理后，原本处于「故障阻断」保护下的程序将立即允许直接裸连联网，可能暴露真实网络 IP。"
          onConfirm={async () => {
            await cleanupRules.mutateAsync();
            Toast.success({ content: "已清理残留阻断规则", duration: 1.8, showClose: false });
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
          title="卸载组件"
          confirmLabel="卸载"
          loading={uninstallComp.isPending}
          text="将停止并删除分流服务，并清除它的所有阻断规则。需要管理员授权。"
          onConfirm={async () => {
            await uninstallComp.mutateAsync();
            Toast.success({ content: "已卸载服务组件", duration: 1.8, showClose: false });
            setConfirmAction(null);
          }}
          onCancel={() => setConfirmAction(null)}
        />
      )}
    </PageFrame>
  );
}
