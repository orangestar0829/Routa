import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  Button,
  Collapse,
  Divider,
  Input,
  Modal,
  Popover,
  Progress,
  Select,
  Toast,
  Typography,
} from "@douyinfe/semi-ui-19";
import { IconInfoCircle } from "@douyinfe/semi-icons";
import type {
  Listener,
  NodeRef,
  RuntimeStatus,
  Subscription,
  SubscriptionPreview,
} from "../../bindings";
import { useModel, useSaveSubscription } from "../../api/client";
import { subscriptionError, useSubscriptionCommands } from "../../api/subscriptions";
import { formatBytes } from "../../lib/format";
import { nodeKey } from "../../lib/refs";
import {
  applicationProblem,
  subscriptionHost,
  subscriptionHostOrNull,
  subscriptionProblem,
  subscriptionTime,
} from "../../lib/subscriptions";
import {
  getWindowBodyContainer,
  InlineAlert,
  modalFixedProps,
  scrollExpandedIntoView,
} from "../../components/Primitives";
import { useApplyResult } from "../../components/ApplyResultSnackbar";
import i18n from "../../i18n";

export interface SubscriptionVM {
  sub: Subscription;
  busy: boolean;
  host: string;
  failedReason: string | null;
  skippedTailscale: number;
  hasQuota: boolean;
  uploadBytes: number | null;
  downloadBytes: number | null;
  used: number | null;
  total: number | null;
  remaining: number | null;
  pct: number;
  days: number | null;
  daysLabel: string | null;
  expireDateText: string | null;
  quotaTone: "blue" | "amber" | "red";
  cardTone: "ok" | "warn" | "error";
  relativeUpdated: string;
  exactUpdated: string;
  intervalLabel: string;
  nextAtText: string;
  fallbackLabel: string | null;
  protocols: string[];
}

export interface SchemeViewProps {
  items: SubscriptionVM[];
  onUpdate: (sub: Subscription) => void;
  onViewNodes: (subId: string) => void;
  onEdit: (sub: Subscription) => void;
  onEditAdvanced: (sub: Subscription) => void;
  onDelete: (sub: Subscription) => void;
}

export function formatRelativeTime(unix: number | null | undefined): string {
  if (unix == null) return i18n.t("subscriptions:noRecord");
  const diffSec = Math.max(0, Math.floor(Date.now() / 1000) - unix);
  if (diffSec < 60) return i18n.t("subscriptions:time.justNow");
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return i18n.t("subscriptions:time.minutesAgo", { count: mins });
  const hours = Math.floor(mins / 60);
  if (hours < 24) return i18n.t("subscriptions:time.hoursAgo", { count: hours });
  const days = Math.floor(hours / 24);
  return i18n.t("subscriptions:time.daysAgo", { count: days });
}

export function formatIntervalLabel(mins: number | null): string {
  if (!mins) return i18n.t("subscriptions:interval.manual");
  if (mins % 1440 === 0) {
    const days = mins / 1440;
    return days === 1
      ? i18n.t("subscriptions:interval.daily")
      : i18n.t("subscriptions:interval.everyDays", { count: days });
  }
  if (mins % 60 === 0) {
    return i18n.t("subscriptions:interval.everyHours", { count: mins / 60 });
  }
  return i18n.t("subscriptions:interval.everyMinutes", { count: mins });
}

export function toneColor(tone: "blue" | "amber" | "red"): string {
  if (tone === "red") return "var(--semi-color-danger)";
  if (tone === "amber") return "var(--semi-color-warning)";
  return "var(--semi-color-primary)";
}

export function deriveSubscriptionVM(
  sub: Subscription,
  busyIds: Set<string>,
  listeners: Listener[],
  runtimeStatus?: Pick<RuntimeStatus, "core" | "last_apply">,
): SubscriptionVM {
  const busy = busyIds.has(sub.id);
  const host = subscriptionHost(sub.url);
  const failedReason = subscriptionProblem(sub, runtimeStatus);
  const skippedTailscale =
    sub.last_result && "Ok" in sub.last_result
      ? (sub.last_result.Ok.skipped_tailscale ?? 0)
      : 0;

  const usage = sub.info?.usage ?? null;
  const uploadBytes = usage?.upload ?? null;
  const downloadBytes = usage?.download ?? null;
  const used =
    uploadBytes != null || downloadBytes != null
      ? (uploadBytes ?? 0) + (downloadBytes ?? 0)
      : null;
  const total = usage?.total ?? null;
  const hasQuota = used != null && total != null && total > 0;
  const pct =
    used != null && total != null && total > 0
      ? Math.min(100, Math.round((used / total) * 100))
      : 0;
  const remaining =
    used != null && total != null && total > 0 ? Math.max(0, total - used) : null;

  const days = usage?.expire
    ? Math.max(0, Math.ceil((usage.expire * 1000 - Date.now()) / 86400000))
    : null;
  const daysLabel =
    days != null
      ? days === 0
        ? i18n.t("subscriptions:quota.expiresToday")
        : i18n.t("subscriptions:quota.days", { count: days })
      : null;
  const dateLocale = i18n.language || "zh-CN";
  const expireDateText = usage?.expire
    ? new Date(usage.expire * 1000).toLocaleDateString(dateLocale)
    : null;

  const quotaTone: "blue" | "amber" | "red" =
    pct >= 100 ? "red" : pct >= 85 || (days != null && days <= 5) ? "amber" : "blue";

  const cardTone: "ok" | "warn" | "error" = failedReason
    ? "error"
    : hasQuota && (quotaTone === "amber" || quotaTone === "red")
      ? "warn"
      : "ok";

  const nextAt =
    sub.last_updated && sub.update_interval_mins
      ? sub.last_updated + sub.update_interval_mins * 60
      : null;

  const fallbackMatch = sub.fallback_listener
    ? listeners.find((l) => l.id === sub.fallback_listener)
    : undefined;
  const fallbackLabel = fallbackMatch
    ? `${fallbackMatch.name} (:${fallbackMatch.port})`
    : null;

  const protocols = Array.from(new Set(sub.nodes.map((n) => n.proxy_type))).slice(0, 3);

  return {
    sub,
    busy,
    host,
    failedReason,
    skippedTailscale,
    hasQuota,
    uploadBytes,
    downloadBytes,
    used,
    total,
    remaining,
    pct,
    days,
    daysLabel,
    expireDateText,
    quotaTone,
    cardTone,
    relativeUpdated: formatRelativeTime(sub.last_updated),
    exactUpdated: subscriptionTime(sub.last_updated),
    intervalLabel: formatIntervalLabel(sub.update_interval_mins),
    nextAtText: !sub.update_interval_mins
      ? i18n.t("subscriptions:interval.manualOnly")
      : subscriptionTime(nextAt),
    fallbackLabel,
    protocols,
  };
}

export function QuotaBar({
  pct,
  tone,
  slim = false,
}: {
  pct: number;
  tone: "blue" | "amber" | "red";
  slim?: boolean;
}) {
  const { t } = useTranslation("subscriptions");
  return (
    <Progress
      percent={pct}
      stroke={toneColor(tone)}
      size={slim ? "small" : "default"}
      showInfo={false}
      aria-label={t("quota.ariaUsage")}
      style={{ margin: 0 }}
    />
  );
}

/** On-demand metadata popover keeping main cards clean (AGENTS.md 减少常驻说明). */
export function SubscriptionInfoPopover({
  vm,
  position = "bottomRight",
}: {
  vm: SubscriptionVM;
  position?: "bottomLeft" | "bottomRight" | "bottom";
}) {
  const { t } = useTranslation("subscriptions");
  const rows: { k: string; v: string }[] = [
    {
      k: t("popover.lastSync"),
      v: vm.sub.last_updated
        ? t("popover.withDetail", { value: vm.exactUpdated, detail: vm.relativeUpdated })
        : vm.exactUpdated,
    },
    { k: t("popover.schedule"), v: vm.intervalLabel },
    ...(vm.sub.update_interval_mins ? [{ k: t("popover.nextUpdate"), v: vm.nextAtText }] : []),
    { k: t("popover.fallback"), v: vm.fallbackLabel ?? t("popover.fallbackDirect") },
    ...(vm.hasQuota
      ? [
          {
            k: t("popover.upDown"),
            v: `${formatBytes(vm.uploadBytes ?? 0)} / ${formatBytes(vm.downloadBytes ?? 0)}`,
          },
          {
            k: t("popover.expireDate"),
            v: vm.daysLabel
              ? t("popover.withDetail", {
                  value: vm.expireDateText ?? t("popover.notProvided"),
                  detail: vm.daysLabel,
                })
              : (vm.expireDateText ?? t("popover.notProvided")),
          },
        ]
      : []),
    ...(vm.skippedTailscale > 0
      ? [
          {
            k: t("popover.nodeFilter"),
            v: t("popover.skippedTailscale", { count: vm.skippedTailscale }),
          },
        ]
      : []),
  ];

  return (
    <Popover
      trigger="click"
      clickToHide
      position={position}
      getPopupContainer={getWindowBodyContainer}
      content={
        <div
          style={{
            width: 276,
            padding: "12px 14px",
            display: "flex",
            flexDirection: "column",
            gap: 8,
          }}
          onClick={(e) => e.stopPropagation()}
        >
          <div style={{ display: "flex", flexDirection: "column", gap: 2 }}>
            <Typography.Text strong>{vm.sub.name}</Typography.Text>
            <Typography.Text type="tertiary" size="small" style={{ wordBreak: "break-all" }}>
              {vm.host}
            </Typography.Text>
          </div>

          <Divider margin={0} />

          <div
            className="tabular-nums"
            style={{
              display: "grid",
              gridTemplateColumns: "auto 1fr",
              columnGap: 12,
              rowGap: 6,
              alignItems: "baseline",
            }}
          >
            {rows.map((row) => (
              <div key={row.k} style={{ display: "contents" }}>
                <Typography.Text type="tertiary" size="small" style={{ whiteSpace: "nowrap" }}>
                  {row.k}
                </Typography.Text>
                <Typography.Text
                  size="small"
                  ellipsis={{ showTooltip: true }}
                  style={{ textAlign: "end", fontWeight: 500, minWidth: 0 }}
                >
                  {row.v}
                </Typography.Text>
              </div>
            ))}
          </div>

          {!vm.hasQuota && (
            <div
              style={{
                padding: "6px 8px",
                borderRadius: "var(--semi-border-radius-small)",
                backgroundColor: "var(--semi-color-fill-0)",
                border: "1px solid var(--semi-color-border)",
              }}
            >
              <Typography.Text type="tertiary" size="small" style={{ lineHeight: 1.45 }}>
                {t("popover.quotaDisclaimer")}
              </Typography.Text>
            </div>
          )}
        </div>
      }
    >
      <span style={{ display: "inline-flex" }} onClick={(e) => e.stopPropagation()}>
        <Button
          size="small"
          theme="borderless"
          type="tertiary"
          aria-label={t("popover.ariaDetails", { name: vm.sub.name })}
          title={t("popover.titleDetails")}
          icon={<IconInfoCircle size="small" />}
          style={{ width: 24, height: 24, padding: 0 }}
        />
      </span>
    </Popover>
  );
}

/** Single unified fixed-height Modal across Edit -> Preview steps (no width/height jump). */
export function SubscriptionFormModal({
  subscription,
  showAdvanced = false,
  onSavedRefresh,
  onClose,
}: {
  subscription: Subscription;
  showAdvanced?: boolean;
  onSavedRefresh?: (sub: Subscription) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation("subscriptions");
  const { t: commonT } = useTranslation("common");
  const { t: nodesT } = useTranslation("nodes");
  const { data: model } = useModel();
  const saveSub = useSaveSubscription({ errorFeedback: "local" });
  const subCmds = useSubscriptionCommands();
  const { show: showOutcome } = useApplyResult();

  const subscriptions = model?.subscriptions ?? [];
  const listeners = useMemo(() => (model?.listeners ?? []), [model]);
  const isEdit = subscriptions.some((s) => s.id === subscription.id);

  const [name, setName] = useState(subscription.name);
  const [url, setUrl] = useState(subscription.url);
  const [intervalMins, setIntervalMins] = useState<number | null>(
    subscription.update_interval_mins,
  );
  const [fallbackListener, setFallbackListener] = useState<string | null>(
    subscription.fallback_listener ?? null,
  );
  const [preview, setPreview] = useState<SubscriptionPreview | null>(null);
  const [replacementKey, setReplacementKey] = useState("");
  const [busy, setBusy] = useState(false);
  const [urlErr, setUrlErr] = useState("");
  const [submitErr, setSubmitErr] = useState("");
  const urlRef = useRef<HTMLInputElement>(null);
  const advCollapseRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (showAdvanced) {
      scrollExpandedIntoView(advCollapseRef.current, 120);
    }
  }, [showAdvanced]);

  let validUrl = false;
  try {
    validUrl = ["https:", "http:"].includes(new URL(url.trim()).protocol);
  } catch {
    validUrl = false;
  }

  const replacementOptions = useMemo(() => {
    if (!preview) return [];
    const fromSelf = preview.subscription.nodes.map((n) => ({
      ref: { subscription_id: preview.subscription.id, name: n.name } as NodeRef,
      label: n.name,
    }));
    const fromOthers = subscriptions
      .filter((s) => s.id !== preview.subscription.id)
      .flatMap((s) =>
        s.nodes.map((n) => ({
          ref: { subscription_id: s.id, name: n.name } as NodeRef,
          label: `${s.name} / ${n.name}`,
        })),
      );
    const fromManual = (model?.manual_nodes ?? []).map((n) => ({
      ref: { manual_id: n.id } as NodeRef,
      label: t("form.manualNodeLabel", { name: n.name }),
    }));
    return [...fromSelf, ...fromOthers, ...fromManual];
  }, [preview, subscriptions, model?.manual_nodes, t]);

  const applyPreview = async (
    p: SubscriptionPreview,
    rep: NodeRef | null,
    successLabel: string,
  ) => {
    const outcome = await subCmds.commit(p, rep);
    showOutcome(outcome);
    if (!applicationProblem(outcome)) {
      Toast.success({
        content: t("form.commitSuccess", {
          label: successLabel,
          count: p.subscription.nodes.length,
        }),
        duration: 1.8,
        showClose: false,
      });
    }
    onClose();
  };

  const handleSubmit = async () => {
    if (!validUrl) {
      setUrlErr(url.trim() ? t("form.urlInvalid") : t("form.urlRequired"));
      urlRef.current?.focus();
      return;
    }
    setUrlErr("");
    setSubmitErr("");

    const cleanUrl = url.trim();
    const urlChanged = isEdit && cleanUrl !== subscription.url;
    const hostname = subscriptionHostOrNull(cleanUrl);
    const finalName = name.trim() || hostname || t("form.defaultName");

    const nextSub: Subscription = {
      ...subscription,
      name: finalName,
      url: cleanUrl,
      update_interval_mins: intervalMins,
      fallback_listener: fallbackListener,
      fallback_exit: listeners.find((l) => l.id === fallbackListener)?.exit ?? null,
    };

    setBusy(true);
    try {
      if (!isEdit) {
        const p = await subCmds.preview(nextSub);
        await applyPreview(p, null, t("form.addedLabel"));
      } else if (urlChanged) {
        const p = await subCmds.preview(nextSub);
        if (p.affected.length > 0) {
          setReplacementKey("");
          setPreview(p);
        } else {
          await applyPreview(p, null, t("form.savedUpdatedLabel"));
        }
      } else {
        await saveSub.mutateAsync(nextSub);
        onClose();
        onSavedRefresh?.(nextSub);
      }
    } catch (e) {
      setSubmitErr(subscriptionError(e));
    } finally {
      setBusy(false);
    }
  };

  const confirmPreview = async () => {
    if (!preview) return;
    const rep =
      replacementOptions.find((o) => nodeKey(o.ref) === replacementKey)?.ref ?? null;
    setBusy(true);
    setSubmitErr("");
    try {
      await applyPreview(preview, rep, t("form.savedUpdatedLabel"));
    } catch (e) {
      setSubmitErr(subscriptionError(e));
    } finally {
      setBusy(false);
    }
  };

  const advFallbackName = fallbackListener
    ? (listeners.find((l) => l.id === fallbackListener)?.name ?? t("form.fallbackConfigured"))
    : t("form.directFetch");
  const advSummary = `${formatIntervalLabel(intervalMins)} · ${
    fallbackListener ? t("cards.fallbackSet", { label: advFallbackName }) : advFallbackName
  }`;

  return (
    <Modal
      visible
      title={
        <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
          <span>
            {preview
              ? t("form.titlePreview")
              : isEdit
                ? t("form.titleEdit")
                : t("form.titleAdd")}
          </span>
        </div>
      }
      onCancel={busy ? undefined : onClose}
      width={560}
      {...modalFixedProps("sm")}
      footer={
        preview ? (
          <div
            style={{
              display: "flex",
              justifyContent: "space-between",
              alignItems: "center",
              gap: 8,
            }}
          >
            <Button
              disabled={busy}
              onClick={() => {
                setSubmitErr("");
                setPreview(null);
              }}
            >
              {t("form.backToEdit")}
            </Button>
            <div style={{ display: "flex", gap: 8 }}>
              <Button disabled={busy} onClick={onClose}>
                {t("form.keepPrevious")}
              </Button>
              <Button
                theme="solid"
                type="primary"
                loading={busy}
                disabled={preview.affected.length > 0 && !replacementKey}
                onClick={() => void confirmPreview()}
              >
                {t("form.confirmApply")}
              </Button>
            </div>
          </div>
        ) : (
          <div
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 10,
            }}
          >
            <div style={{ minWidth: 0, flex: 1, textAlign: "start" }}>
              {submitErr && (
                <Typography.Text role="alert" type="danger" size="small" strong>
                  {submitErr}
                </Typography.Text>
              )}
            </div>
            <div style={{ display: "flex", gap: 8, flexShrink: 0 }}>
              <Button disabled={busy} onClick={onClose}>
                {t("form.cancel")}
              </Button>
              <Button
                theme="solid"
                type="primary"
                loading={busy}
                onClick={() => void handleSubmit()}
              >
                {isEdit ? t("form.save") : t("form.add")}
              </Button>
            </div>
          </div>
        )
      }
    >
      {preview ? (
        <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
          {submitErr && <InlineAlert type="danger" description={submitErr} />}

          <div
            style={{
              padding: 14,
              borderRadius: "var(--semi-border-radius-medium)",
              backgroundColor: "var(--semi-color-fill-0)",
              border: "1px solid var(--semi-color-border)",
            }}
          >
            <Typography.Text strong style={{ fontSize: 15 }}>
              {preview.subscription.name}
            </Typography.Text>
            <Typography.Text
              type="tertiary"
              size="small"
              style={{ display: "block", marginTop: 2 }}
            >
              {subscriptionHost(preview.subscription.url)}
              {preview.via_proxy ? t("form.viaProxy") : ""}
            </Typography.Text>
            <div className="tabular-nums" style={{ marginTop: 8, fontSize: 20, fontWeight: 600 }}>
              {preview.subscription.nodes.length}{" "}
              <Typography.Text type="secondary" size="small" style={{ fontWeight: 400 }}>
                {t("form.previewSummary", {
                  added: preview.added.length,
                  removed: preview.removed.length,
                })}
                {preview.skipped_tailscale > 0
                  ? t("form.previewSkippedTailscale", { count: preview.skipped_tailscale })
                  : ""}
              </Typography.Text>
            </div>
          </div>

          {preview.affected.length > 0 && (
            <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              <InlineAlert
                type="warning"
                description={t("form.affectedWarning", {
                  affected: preview.affected
                    .map((item) => {
                      if (typeof item === "string") {
                        return item === "NodeMonitor" ? t("usage.nodeMonitor") : item;
                      }
                      if ("NodeGroup" in item) {
                        return t("usage.nodeGroup", { name: item.NodeGroup });
                      }
                      if ("ProxyChain" in item) return nodesT("chain.usage", { name: item.ProxyChain });
                      if ("SharedRule" in item) return commonT("nav.sharedRouting") + " #" + item.SharedRule;
                      return item.Direct;
                    })
                    .join(t("listSep")),
                })}
              />
              <Select
                placeholder={t("form.replacementPlaceholder")}
                value={replacementKey || undefined}
                onChange={(v) => setReplacementKey(String(v))}
                style={{ width: "100%" }}
                optionList={replacementOptions.map((o) => ({
                  value: nodeKey(o.ref),
                  label: o.label,
                }))}
              />
            </div>
          )}

          <div
            style={{
              border: "1px solid var(--semi-color-border)",
              borderRadius: "var(--semi-border-radius-medium)",
              overflowY: "auto",
              maxHeight: 168,
            }}
          >
            {preview.subscription.nodes.map((n, i) => (
              <div
                key={`${n.name}-${i}`}
                style={{
                  display: "flex",
                  justifyContent: "space-between",
                  padding: "8px 12px",
                  borderTop: i > 0 ? "1px solid var(--semi-color-border)" : "none",
                  fontSize: 13,
                }}
              >
                <span>{n.name}</span>
                <Typography.Text type="tertiary" size="small">
                  {n.proxy_type}
                </Typography.Text>
              </div>
            ))}
          </div>
        </div>
      ) : (
        <div style={{ display: "flex", flexDirection: "column", gap: 15 }}>
          <div>
            <Typography.Text strong size="small" style={{ display: "block", marginBottom: 6 }}>
              {t("form.nameLabel")}
            </Typography.Text>
            <Input
              placeholder={t("form.namePlaceholder")}
              value={name}
              onChange={(v) => {
                setName(v);
                if (submitErr) setSubmitErr("");
              }}
            />
          </div>

          <div>
            <Typography.Text strong size="small" style={{ display: "block", marginBottom: 6 }}>
              {t("form.urlLabel")}
            </Typography.Text>
            <Input
              ref={urlRef}
              placeholder="https://…"
              mode={isEdit ? "password" : undefined}
              value={url}
              validateStatus={urlErr || (url.length > 0 && !validUrl) ? "error" : "default"}
              onChange={(v) => {
                setUrl(v);
                if (urlErr) setUrlErr("");
                if (submitErr) setSubmitErr("");
              }}
            />
            {(urlErr || (url.length > 0 && !validUrl)) && (
              <Typography.Text
                type="danger"
                size="small"
                style={{ marginTop: 4, display: "block" }}
              >
                {urlErr || t("form.urlInvalid")}
              </Typography.Text>
            )}
          </div>

          <div ref={advCollapseRef}>
            <Collapse
              defaultActiveKey={showAdvanced ? ["adv"] : []}
              onChange={(keys) => {
                if (Array.isArray(keys) ? keys.length > 0 : Boolean(keys)) {
                  scrollExpandedIntoView(advCollapseRef.current);
                }
              }}
            >
              <Collapse.Panel
                header={
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      width: "100%",
                      paddingInlineEnd: 8,
                    }}
                  >
                    <span>{t("form.advancedOptions")}</span>
                    <span style={{ fontSize: 12, fontWeight: 400, color: "var(--semi-color-text-2)" }}>
                      {advSummary}
                    </span>
                  </div>
                }
                itemKey="adv"
              >
                <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
                  <div>
                    <Typography.Text size="small" style={{ display: "block", marginBottom: 4 }}>
                      {t("form.intervalLabel")}
                    </Typography.Text>
                    <Select
                      style={{ width: "100%" }}
                      value={intervalMins ?? 0}
                      onChange={(v) => setIntervalMins(Number(v) > 0 ? Number(v) : null)}
                      optionList={[
                        { value: 0, label: t("interval.manualOnly") },
                        { value: 360, label: t("form.interval6h") },
                        { value: 720, label: t("form.interval12h") },
                        { value: 1440, label: t("form.interval24h") },
                        { value: 4320, label: t("form.interval3d") },
                        { value: 10080, label: t("form.interval7d") },
                      ]}
                    />
                  </div>
                  <div>
                    <Typography.Text size="small" style={{ display: "block", marginBottom: 4 }}>
                      {t("form.fallbackLabel")}
                    </Typography.Text>
                    <Select
                      style={{ width: "100%" }}
                      value={fallbackListener ?? ""}
                      onChange={(v) => setFallbackListener(v ? String(v) : null)}
                      optionList={[
                        { value: "", label: t("form.fallbackNone") },
                        ...listeners
                          .filter((l) => l.exit)
                          .map((l) => ({ value: l.id, label: `${l.name} (:${l.port})` })),
                      ]}
                    />
                  </div>
                </div>
              </Collapse.Panel>
            </Collapse>
          </div>
        </div>
      )}
    </Modal>
  );
}
