import { useDeferredValue, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { isRtlLocale } from "../i18n";
import { selectableOutboundInterfaces } from "../lib/processRule";
import {
  Button,
  Card,
  Collapse,
  Dropdown,
  Input,
  Modal,
  Radio,
  RadioGroup,
  Select,
  Space,
  Switch,
  Tag,
  Toast,
  Tooltip,
  Typography,
} from "@douyinfe/semi-ui-19";
import {
  IconArrowDown,
  IconArrowUp,
  IconChevronDown,
  IconCopy,
  IconMore,
  IconPlus,
} from "@douyinfe/semi-icons";
import type {
  DelayResult,
  Exit,
  ExitKind,
  ExitMember,
  GroupStrategy,
  Listener,
  ListenerType,
  Model,
  NodeRef,
  PortRule,
  RuleAction,
} from "../bindings";
import {
  errorMessage,
  isValidationError,
  useDeleteListener,
  useModel,
  useSaveExit,
  useSaveListener,
  useSaveProxy,
  useSelectGroupMember,
  useStatus,
  useTestDelays,
  useTraffic,
  validationText,
} from "../api/client";
import { formatBytes, formatRate } from "../lib/format";
import { proposePort, TYPE_LABEL } from "../lib/overviewModel";
import { expandMembers, memberKey, nodeKey, nodeLabel, proxyNameOf } from "../lib/refs";
import { ConfirmDeleteModal } from "../components/ConfirmModal";
import { FilterBar, FilterEmptyState } from "../components/FilterBar";
import { DelayBadge } from "../components/DelayBadge";
import { isProxyChain } from "../lib/proxyChain";
import { NodePickerModal } from "../components/NodePickerModal";
import {
  InlineAlert,
  modalFixedProps,
  PageFrame,
  PickerTrigger,
  scrollExpandedIntoView,
} from "../components/Primitives";
import { ListenerRoutingEditor, validateRules } from "../components/ListenerRoutingEditor";
import { useApplyResult } from "../components/ApplyResultSnackbar";

export function newListener(existing: Listener[]): Listener {
  return {
    id: `lis-${Date.now()}`,
    name: "",
    listener_type: "Mixed",
    listen: "127.0.0.1",
    port: proposePort(existing),
    auth: null,
    exit: null,
    user_enabled: true,
    routing: null,
  };
}

function MemberMultiSelect({
  model,
  delays,
  value,
  onChange,
}: {
  model: Model | undefined;
  delays: Partial<Record<string, { ms: number | null }>>;
  value: ExitMember[];
  onChange: (members: ExitMember[]) => void;
}) {
  const { t } = useTranslation("listeners");
  const optionGroups = useMemo(() => {
    if (!model) return [];
    return [
      {
        label: t("memberSelect.subGroups"),
        children: model.subscriptions.map((s) => ({
          key: `gs:${s.id}`,
          member: { group: { Subscription: s.id } } as ExitMember,
          label: t("memberSelect.groupItem", { name: s.name, count: s.nodes.length }),
        })),
      },
      {
        label: t("memberSelect.customGroups"),
        children: model.node_groups.map((g) => ({
          key: `gc:${g.id}`,
          member: { group: { Custom: g.id } } as ExitMember,
          label: t("memberSelect.groupItem", {
            name: g.name,
            count: expandMembers(model, [{ group: { Custom: g.id } }]).length,
          }),
        })),
      },
      ...model.subscriptions.map((s) => ({
        label: s.name,
        children: s.nodes.map((n) => {
          const proxy = `${s.name}/${n.name}`;
          const ms = delays[proxy]?.ms;
          return {
            key: `s:${s.id}/${n.name}`,
            member: { subscription_id: s.id, name: n.name } as ExitMember,
            label: ms != null ? `${n.name} (${ms} ms)` : n.name,
          };
        }),
      })),
      {
        label: t("memberSelect.manualNodes"),
        children: model.manual_nodes.filter((n) => !("Chain" in n.kind)).map((n) => ({
          key: `m:${n.id}`,
          member: { manual_id: n.id } as ExitMember,
          label: n.name,
        })),
      },
    ];
  }, [model, delays, t]);

  const flat = useMemo(() => optionGroups.flatMap((g) => g.children), [optionGroups]);
  const selectedKeys = value.map(memberKey);

  return (
    <Select
      multiple
      filter
      placeholder={t("memberSelect.placeholder")}
      style={{ width: "100%" }}
      value={selectedKeys}
      onChange={(vals) => {
        const keys = Array.isArray(vals) ? vals.map(String) : [];
        const next = keys
          .map((k) => flat.find((o) => o.key === k)?.member)
          .filter((m): m is ExitMember => !!m);
        onChange(next);
      }}
    >
      {optionGroups.map((g) =>
        g.children.length > 0 ? (
          <Select.OptGroup key={g.label} label={g.label}>
            {g.children.map((c) => (
              <Select.Option key={c.key} value={c.key}>
                {c.label}
              </Select.Option>
            ))}
          </Select.OptGroup>
        ) : null,
      )}
    </Select>
  );
}

export function ListenerFormModal({
  listener,
  initialNode,
  onClose,
}: {
  listener: Listener;
  initialNode?: NodeRef;
  onClose: () => void;
}) {
  const { t } = useTranslation("listeners");
  const { data: model } = useModel();
  const { data: status } = useStatus();
  const saveProxy = useSaveProxy({ errorFeedback: "local" });

  const listeners = useMemo(() => model?.listeners ?? [], [model]);
  const exits = useMemo(() => model?.exits ?? [], [model]);
  const isEdit = listeners.some((x) => x.id === listener.id);
  const existingExit: Exit = exits.find((e) => e.id === listener.exit) ?? {
    id: `proxy-${listener.id}`,
    name: `代理-${listener.id}`,
    interface: null,
    kind: initialNode ? ({ Node: { node: initialNode } } as ExitKind) : ("Direct" as ExitKind),
  };

  const [name, setName] = useState(listener.name);
  const [port, setPort] = useState(String(listener.port));
  const [listenerType, setListenerType] = useState<ListenerType>(listener.listener_type);
  const [userEnabled, setUserEnabled] = useState(listener.user_enabled);
  const [allowLan, setAllowLan] = useState(
    !["127.0.0.1", "::1", "localhost"].includes(listener.listen),
  );
  const [iface, setIface] = useState<string | null>(existingExit.interface);
  const [authEnabled, setAuthEnabled] = useState(Boolean(listener.auth));
  const [username, setUsername] = useState(listener.auth?.username ?? "");
  const [password, setPassword] = useState(listener.auth?.password ?? "");

  const [mode, setMode] = useState<"rules" | "forward" | "direct">(
    listener.routing ? "rules" : existingExit.kind === "Direct" ? "direct" : "forward",
  );
  const [destKind, setDestKind] = useState<"Node" | "Group">(
    typeof existingExit.kind === "object" && "Group" in existingExit.kind ? "Group" : "Node",
  );
  const [singleNode, setSingleNode] = useState<NodeRef | null>(
    typeof existingExit.kind === "object" && "Node" in existingExit.kind
      ? existingExit.kind.Node.node
      : (initialNode ?? null),
  );
  const [strategy, setStrategy] = useState<GroupStrategy>(
    typeof existingExit.kind === "object" && "Group" in existingExit.kind
      ? existingExit.kind.Group.strategy
      : "UrlTest",
  );
  const [members, setMembers] = useState<ExitMember[]>(
    typeof existingExit.kind === "object" && "Group" in existingExit.kind
      ? existingExit.kind.Group.members
      : [],
  );
  const [selectedInGroup, setSelectedInGroup] = useState<NodeRef | null>(
    typeof existingExit.kind === "object" && "Group" in existingExit.kind
      ? existingExit.kind.Group.selected
      : null,
  );

  const { t: commonT } = useTranslation("common");
  const [inherits, setInherits] = useState(!!listener.inherit_shared_rules);
  const [rules, setRules] = useState<PortRule[]>(listener.routing?.rules ?? []);
  const [unmatched, setUnmatched] = useState<RuleAction>(listener.routing?.unmatched ?? "Proxy");
  const [pickingSingle, setPickingSingle] = useState(false);
  const [pickingGroupNode, setPickingGroupNode] = useState(false);
  const [error, setError] = useState("");
  const [nameErr, setNameErr] = useState("");
  const [portErr, setPortErr] = useState("");
  const [destErr, setDestErr] = useState("");

  const nameInputRef = useRef<HTMLInputElement>(null);
  const portInputRef = useRef<HTMLInputElement>(null);
  const advCollapseRef = useRef<HTMLDivElement>(null);

  const handleMembersChange = (nextMembers: ExitMember[]) => {
    setMembers(nextMembers);
    if (destErr) setDestErr("");
    if (selectedInGroup && model) {
      const expanded = expandMembers(model, nextMembers);
      if (!expanded.some((r) => nodeKey(r) === nodeKey(selectedInGroup))) {
        setSelectedInGroup(null);
      }
    }
  };

  const submit = async () => {
    setError("");
    setNameErr("");
    setPortErr("");
    setDestErr("");

    if (!name.trim()) {
      setNameErr(t("form.errors.nameRequired"));
      nameInputRef.current?.scrollIntoView({ behavior: "smooth", block: "center" });
      nameInputRef.current?.focus();
      return;
    }
    const p = Number(port);
    if (!Number.isInteger(p) || p < 1 || p > 65535) {
      setPortErr(t("form.errors.portRange"));
      portInputRef.current?.scrollIntoView({ behavior: "smooth", block: "center" });
      portInputRef.current?.focus();
      return;
    }
    const conflict = listeners.find((x) => x.id !== listener.id && x.port === p);
    if (conflict) {
      setPortErr(
        conflict.managed
          ? t("form.errors.portUsedBySystem", { port: p })
          : t("form.errors.portUsedByOther", { port: p }),
      );
      portInputRef.current?.scrollIntoView({ behavior: "smooth", block: "center" });
      portInputRef.current?.focus();
      return;
    }

    if (mode === "rules") {
      const ruleErr = validateRules(rules);
      if (ruleErr) {
        setError(ruleErr);
        return;
      }
    }

    let kind: ExitKind = "Direct";
    if (mode !== "direct") {
      if (destKind === "Node") {
        if (!singleNode) {
          setDestErr(t("form.errors.nodeRequired"));
          return;
        }
        kind = { Node: { node: singleNode } };
      } else {
        if (!members.length) {
          setDestErr(t("form.errors.membersRequired"));
          return;
        }
        kind = {
          Group: {
            strategy,
            members,
            selected: strategy === "Select" ? selectedInGroup : null,
          },
        };
      }
    }

    const nextExit: Exit = {
      ...existingExit,
      name: isEdit ? existingExit.name : `代理-${name.trim()}`,
      interface: iface,
      kind,
    };

    const nextListener: Listener = {
      ...listener,
      name: name.trim(),
      port: p,
      listener_type: listenerType,
      listen: allowLan ? "0.0.0.0" : "127.0.0.1",
      user_enabled: userEnabled,
      auth: authEnabled ? { username, password } : null,
      exit: nextExit.id,
      inherit_shared_rules: inherits,
      routing: mode === "rules" ? { rules, unmatched } : null,
    };

    try {
      await saveProxy.mutateAsync(nextListener, nextExit);
      Toast.success({
        content: isEdit
          ? t("toast.updated", { name: nextListener.name })
          : t("toast.created", { name: nextListener.name }),
        duration: 1.6,
        showClose: false,
      });
      onClose();
    } catch (e) {
      if (isValidationError(e)) {
        setError(validationText(e.errors));
      } else {
        setError(errorMessage(e));
      }
    }
  };

  const expandedGroupMembers = useMemo(
    () => (model ? expandMembers(model, members) : []),
    [model, members],
  );
  const singleNodeLabel = singleNode && model ? nodeLabel(model, singleNode) : t("form.selectNode");
  const groupNodeLabel =
    selectedInGroup && model ? nodeLabel(model, selectedInGroup) : t("form.selectNode");
  const advSummary = `${allowLan ? t("form.advLan") : t("form.advLocal")} · ${authEnabled ? t("form.advAuth") : t("form.advNoAuth")}`;

  return (
    <>
      <Modal
        visible
        title={isEdit ? t("form.editTitle") : t("form.addTitle")}
        onCancel={saveProxy.isPending ? undefined : onClose}
        width={580}
        {...modalFixedProps("lg")}
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <Button disabled={saveProxy.isPending} onClick={onClose}>
              {t("form.cancel")}
            </Button>
            <Button
              theme="solid"
              type="primary"
              loading={saveProxy.isPending}
              onClick={() => void submit()}
            >
              {t("form.save")}
            </Button>
          </div>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
          {error && <InlineAlert type="danger" description={error} />}

          <div>
            <Typography.Text strong size="small" style={{ display: "block", marginBottom: 6 }}>
              {t("form.name")}
            </Typography.Text>
            <Input
              ref={nameInputRef}
              placeholder={t("form.namePlaceholder")}
              value={name}
              validateStatus={nameErr ? "error" : "default"}
              onChange={(v) => {
                setName(v);
                if (nameErr) setNameErr("");
              }}
            />
            {nameErr && (
              <Typography.Text
                type="danger"
                size="small"
                style={{ display: "block", marginTop: 4 }}
              >
                {nameErr}
              </Typography.Text>
            )}
          </div>

          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 12 }}>
            <div>
              <Typography.Text strong size="small" style={{ display: "block", marginBottom: 6 }}>
                {t("form.port")}
              </Typography.Text>
              <Input
                ref={portInputRef}
                type="number"
                value={port}
                validateStatus={portErr ? "error" : "default"}
                onChange={(v) => {
                  setPort(v);
                  if (portErr) setPortErr("");
                }}
              />
              {portErr && (
                <Typography.Text
                  type="danger"
                  size="small"
                  style={{ display: "block", marginTop: 4 }}
                >
                  {portErr}
                </Typography.Text>
              )}
            </div>
            <div>
              <Typography.Text strong size="small" style={{ display: "block", marginBottom: 6 }}>
                {t("form.protocol")}
              </Typography.Text>
              <Select
                style={{ width: "100%" }}
                value={listenerType}
                onChange={(v) => setListenerType(v as ListenerType)}
                optionList={[
                  { value: "Mixed", label: t("form.protocolMixed") },
                  { value: "Http", label: "HTTP" },
                  { value: "Socks", label: "SOCKS5" },
                ]}
              />
            </div>
          </div>

          <div>
            <Typography.Text strong size="small" style={{ display: "block", marginBottom: 6 }}>
              {t("form.trafficMode")}
            </Typography.Text>
            <RadioGroup
              type="button"
              value={mode}
              onChange={(e) => setMode(e.target.value as "rules" | "forward" | "direct")}
            >
              <Radio value="rules">{t("form.modeRules")}</Radio>
              <Radio value="forward">{t("form.modeForward")}</Radio>
              <Radio value="direct">{t("form.modeDirect")}</Radio>
            </RadioGroup>
          </div>

          <Space><Switch aria-label={commonT("routingEditor.inherit")} checked={inherits} onChange={setInherits} />{commonT("routingEditor.inherit")}</Space>
          {inherits && <Typography.Text type="secondary">{commonT("nav.listeners")} → {commonT("nav.sharedRouting")} → {commonT("routingEditor.unmatchedTarget")}</Typography.Text>}
          {mode !== "direct" && (
            <div
              style={{
                display: "flex",
                flexDirection: "column",
                gap: 12,
                padding: 12,
                borderRadius: "var(--semi-border-radius-medium)",
                background: "var(--semi-color-fill-0)",
                border: "1px solid var(--semi-color-border)",
              }}
            >
              <div>
                <Typography.Text strong size="small" style={{ display: "block", marginBottom: 6 }}>
                  {t("form.destType")}
                </Typography.Text>
                <Select
                  style={{ width: "100%" }}
                  value={destKind}
                  onChange={(v) => {
                    setDestKind(v as "Node" | "Group");
                    setDestErr("");
                  }}
                  optionList={[
                    { value: "Node", label: t("form.destNode") },
                    { value: "Group", label: t("form.destGroup") },
                  ]}
                />
              </div>

              {destKind === "Node" ? (
                <div>
                  <Typography.Text
                    strong
                    size="small"
                    style={{ display: "block", marginBottom: 6 }}
                  >
                    {t("form.targetNode")}
                  </Typography.Text>
                  <PickerTrigger
                    label={singleNodeLabel}
                    hasValue={Boolean(singleNode)}
                    error={Boolean(destErr)}
                    onClick={() => setPickingSingle(true)}
                  />
                  {destErr && (
                    <Typography.Text
                      type="danger"
                      size="small"
                      style={{ display: "block", marginTop: 4 }}
                    >
                      {destErr}
                    </Typography.Text>
                  )}
                </div>
              ) : (
                <>
                  <div>
                    <Typography.Text
                      strong
                      size="small"
                      style={{ display: "block", marginBottom: 6 }}
                    >
                      {t("form.strategy")}
                    </Typography.Text>
                    <Select
                      style={{ width: "100%" }}
                      value={strategy}
                      onChange={(v) => setStrategy(v as GroupStrategy)}
                      optionList={[
                        { value: "UrlTest", label: t("strategy.UrlTest") },
                        { value: "Fallback", label: t("strategy.Fallback") },
                        { value: "LoadBalance", label: t("strategy.LoadBalance") },
                        { value: "Select", label: t("strategy.Select") },
                      ]}
                    />
                  </div>
                  <div>
                    <Typography.Text
                      strong
                      size="small"
                      style={{ display: "block", marginBottom: 6 }}
                    >
                      {t("form.members")}
                    </Typography.Text>
                    <MemberMultiSelect
                      model={model}
                      delays={status?.delays ?? {}}
                      value={members}
                      onChange={handleMembersChange}
                    />
                    {destErr && (
                      <Typography.Text
                        type="danger"
                        size="small"
                        style={{ display: "block", marginTop: 4 }}
                      >
                        {destErr}
                      </Typography.Text>
                    )}
                  </div>
                  {strategy === "Select" && (
                    <div>
                      <Typography.Text
                        strong
                        size="small"
                        style={{ display: "block", marginBottom: 6 }}
                      >
                        {t("form.selectedNode")}
                      </Typography.Text>
                      <PickerTrigger
                        label={groupNodeLabel}
                        hasValue={Boolean(selectedInGroup)}
                        onClick={() => setPickingGroupNode(true)}
                      />
                    </div>
                  )}
                </>
              )}
            </div>
          )}

          {mode === "rules" && (
            <ListenerRoutingEditor
              inherited={inherits ? model?.shared_rules?.filter((r) => r.enabled) ?? [] : []}
              providers={model?.shared_rule_providers ?? []}
              rules={rules}
              unmatched={unmatched}
              onRulesChange={setRules}
              onUnmatchedChange={setUnmatched}
            />
          )}

          <div ref={advCollapseRef}>
            <Collapse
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
                    <span>{t("form.advanced")}</span>
                    <Typography.Text type="tertiary" size="small" style={{ fontWeight: 400 }}>
                      {advSummary}
                    </Typography.Text>
                  </div>
                }
                itemKey="advanced"
              >
                <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
                  <div
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "center",
                    }}
                  >
                    <span>{t("form.enableProxy")}</span>
                    <Switch checked={userEnabled} onChange={setUserEnabled} />
                  </div>
                  <div
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "center",
                    }}
                  >
                    <span>{t("form.allowLan")}</span>
                    <Switch checked={allowLan} onChange={setAllowLan} />
                  </div>
                  <div>
                    <Typography.Text size="small" style={{ display: "block", marginBottom: 4 }}>
                      {t("form.outboundInterface")}
                    </Typography.Text>
                    <Select
                      style={{ width: "100%" }}
                      value={iface ?? ""}
                      onChange={(v) => setIface(v ? String(v) : null)}
                      optionList={[
                        { value: "", label: t("form.defaultInterface") },
                        ...selectableOutboundInterfaces(status?.interfaces ?? []).map((n) => ({
                          value: n.guid,
                          label: `${n.friendly_name}${n.is_up ? "" : t("form.ifaceDownSuffix")}`,
                        })),
                      ]}
                    />
                  </div>
                  <div
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "center",
                    }}
                  >
                    <span>{t("form.enableAuth")}</span>
                    <Switch checked={authEnabled} onChange={setAuthEnabled} />
                  </div>
                  {authEnabled && (
                    <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 10 }}>
                      <Input
                        placeholder={t("form.usernamePlaceholder")}
                        value={username}
                        onChange={setUsername}
                      />
                      <Input
                        placeholder={t("form.passwordPlaceholder")}
                        mode="password"
                        value={password}
                        onChange={setPassword}
                      />
                    </div>
                  )}
                </div>
              </Collapse.Panel>
            </Collapse>
          </div>
        </div>
      </Modal>

      {pickingSingle && (
        <NodePickerModal
          visible
          nested
          title={t("form.pickTargetTitle")}
          value={singleNode}
          onCancel={() => setPickingSingle(false)}
          onPick={(node) => {
            setSingleNode(node);
            setDestErr("");
            setPickingSingle(false);
          }}
        />
      )}

      {pickingGroupNode && (
        <NodePickerModal
          visible
          nested
          title={t("form.pickGroupDefaultTitle")}
          accepts={(m, ref) => !isProxyChain(m, ref)}
          value={selectedInGroup}
          members={expandedGroupMembers.length ? members : undefined}
          onCancel={() => setPickingGroupNode(false)}
          onPick={(node) => {
            setSelectedInGroup(node);
            if (!members.some((m) => memberKey(m) === nodeKey(node))) {
              setMembers([...members, node]);
            }
            setPickingGroupNode(false);
          }}
        />
      )}
    </>
  );
}

interface ListenerVM {
  listener: Listener;
  target: Exit | undefined;
  protoLabel: string;
  endpoint: string;
  strategy: string;
  switchable: boolean;
  nodeName: string;
  nodeValid: boolean;
  sourceName: string;
  customIfaceName: string | null;
  isActive: boolean;
  isPortFailed: boolean;
  exitInvalid: boolean;
  proxyKey: string | null;
  delay?: DelayResult;
  delayPending: boolean;
  upRate: number;
  downRate: number;
  totalBytes: number;
}

const LISTENER_GRID_COLUMNS = "minmax(156px, 1.05fr) minmax(156px, 1.15fr) 128px 68px";

function EndpointChip({ endpoint, protoLabel }: { endpoint: string; protoLabel: string }) {
  const { t } = useTranslation("listeners");
  return (
    <Tooltip content={t("endpoint.copyTooltip")}>
      <span style={{ display: "inline-flex", width: "fit-content" }} onClick={(e) => e.stopPropagation()}>
        <Button
          size="small"
          theme="borderless"
          type="tertiary"
          className="tabular-nums"
          icon={<IconCopy size="extra-small" />}
          iconPosition="right"
          style={{
            height: 20,
            padding: "0 4px",
            marginInlineStart: -4,
            fontSize: 12,
            fontWeight: 400,
            color: "var(--semi-color-text-2)",
          }}
          onClick={() => {
            navigator.clipboard?.writeText(endpoint).catch(() => {});
            Toast.success({ content: t("endpoint.copied", { endpoint }), duration: 1.5, showClose: false });
          }}
        >
          <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
            <span>{endpoint}</span>
            <Typography.Text type="tertiary" size="small" style={{ fontSize: 11 }}>
              · {protoLabel}
            </Typography.Text>
          </span>
        </Button>
      </span>
    </Tooltip>
  );
}

function ExitPill({
  vm,
  coreRunning,
  onPick,
  onTest,
}: {
  vm: ListenerVM;
  coreRunning: boolean;
  onPick: () => void;
  onTest: () => void;
}) {
  const dim = !vm.listener.user_enabled;
  return (
    <Space spacing={6} align="center">
      {vm.target && vm.switchable ? (
        <Button
          size="small"
          theme={vm.nodeValid ? "light" : "outline"}
          type={vm.nodeValid ? "tertiary" : "danger"}
          icon={<IconChevronDown size="small" />}
          iconPosition="right"
          onClick={onPick}
          style={{ maxWidth: 240, fontWeight: 500 }}
        >
          <Typography.Text
            size="small"
            ellipsis={{ showTooltip: false }}
            title={vm.nodeName}
            style={{
              maxWidth: 196,
              color: !vm.nodeValid
                ? "var(--semi-color-danger)"
                : dim
                  ? "var(--semi-color-text-2)"
                  : "var(--semi-color-text-0)",
            }}
          >
            {vm.nodeName}
          </Typography.Text>
        </Button>
      ) : (
        <Tag
          size="large"
          color={vm.exitInvalid || !vm.nodeValid ? "red" : "grey"}
          style={{ maxWidth: 220 }}
        >
          <Typography.Text
            size="small"
            ellipsis={{ showTooltip: false }}
            title={vm.nodeName}
            style={{ maxWidth: 196, color: "inherit" }}
          >
            {vm.nodeName}
          </Typography.Text>
        </Tag>
      )}
      {vm.proxyKey && vm.listener.user_enabled && (
        <DelayBadge
          result={vm.delay}
          pending={vm.delayPending}
          running={coreRunning}
          target={vm.listener.name}
          onClick={vm.proxyKey ? onTest : undefined}
        />
      )}
    </Space>
  );
}

function ListenerActionsMenu({
  vm,
  onEdit,
  onDelete,
}: {
  vm: ListenerVM;
  onEdit: () => void;
  onDelete: () => void;
}) {
  const { t, i18n } = useTranslation("listeners");
  return (
    <Dropdown
      trigger="click"
      clickToHide
      position={isRtlLocale(i18n.language) ? "bottomLeft" : "bottomRight"}
      render={
        <Dropdown.Menu>
          <Dropdown.Item onClick={onEdit}>{t("menu.edit")}</Dropdown.Item>
          <Dropdown.Divider />
          <Dropdown.Item type="danger" onClick={onDelete}>
            {t("menu.delete")}
          </Dropdown.Item>
        </Dropdown.Menu>
      }
    >
      <span style={{ display: "inline-flex" }} onClick={(e) => e.stopPropagation()}>
        <Button
          size="small"
          theme="borderless"
          type="tertiary"
          aria-label={t("menu.moreAria", { name: vm.listener.name })}
          icon={<IconMore size="small" />}
        />
      </span>
    </Dropdown>
  );
}

export function ListenersPage() {
  const { t } = useTranslation("listeners");
  const { data: model } = useModel();
  const { data: status } = useStatus();
  const traffic = useTraffic();
  const saveListener = useSaveListener();
  const deleteListener = useDeleteListener({ errorFeedback: "local" });
  const saveExit = useSaveExit();
  const selectGroupMember = useSelectGroupMember();
  const testDelays = useTestDelays();
  const { showError } = useApplyResult();

  const [search, setSearch] = useState("");
  const deferredSearch = useDeferredValue(search);
  const [editing, setEditing] = useState<Listener | null>(null);
  const [deleting, setDeleting] = useState<Listener | null>(null);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const [choosingExit, setChoosingExit] = useState<{ listener: Listener; exit: Exit } | null>(
    null,
  );
  const [optimisticEnabled, setOptimisticEnabled] = useState<Record<string, boolean>>({});

  const toggleListener = (listener: Listener, checked: boolean) => {
    setOptimisticEnabled((prev) => ({ ...prev, [listener.id]: checked }));
    void saveListener
      .mutateAsync({ ...listener, user_enabled: checked })
      .catch(() => {})
      .finally(() => {
        setOptimisticEnabled((prev) => {
          if (!(listener.id in prev)) return prev;
          const next = { ...prev };
          delete next[listener.id];
          return next;
        });
      });
  };

  const listeners = useMemo(() => (model?.listeners ?? []).filter((l) => !l.managed), [model]);
  const exits = useMemo(() => model?.exits ?? [], [model]);
  const failedIds = useMemo(
    () => new Set((status?.failed_listeners ?? []).map((f) => f.id)),
    [status],
  );
  const effectiveIds = useMemo(
    () => new Set(status?.effective_listeners ?? []),
    [status],
  );
  const coreRunning = status?.core === "Running";

  const allItems = useMemo<ListenerVM[]>(() => {
    return listeners.map((listener) => {
      const target = exits.find((e) => e.id === listener.exit);
      const kind = target?.kind;
      const group = kind && typeof kind === "object" && "Group" in kind ? kind.Group : null;
      const manualGroup = group?.strategy === "Select";
      const fixedNode = kind && typeof kind === "object" && "Node" in kind ? kind.Node.node : null;
      const switchable = manualGroup || Boolean(fixedNode);

      const strategy = group
        ? t(`strategy.${group.strategy}`)
        : kind === "Direct"
          ? t("exit.direct")
          : kind
            ? t("exit.fixedNode")
            : t("exit.unset");

      const selected = (manualGroup ? group?.selected : null) ?? fixedNode;
      const nodeValid = !model || !selected || expandMembers(model, [selected]).length > 0;
      const nodeName =
        selected && model
          ? nodeLabel(model, selected)
          : group
            ? manualGroup
              ? t("exit.notSelected")
              : t("exit.autoByCore")
            : strategy;

      const sourceName =
        selected && model
          ? "subscription_id" in selected
            ? (model.subscriptions.find((s) => s.id === selected.subscription_id)?.name ?? "")
            : t("exit.manualNode")
          : "";
      const customIfaceName = target?.interface
        ? ((status?.interfaces ?? []).find((i) => i.guid === target.interface)?.friendly_name ??
          t("exit.ifaceUnavailable"))
        : null;

      const isPortFailed = failedIds.has(listener.id);
      const exitInvalid = !target;
      const isActive = coreRunning && effectiveIds.has(listener.id) && !isPortFailed && !exitInvalid;
      const rate = traffic?.per_listener_rate[listener.id] ?? { up: 0, down: 0 };
      const bytes = traffic?.totals.per_listener[listener.id] ?? { up: 0, down: 0 };

      const proxyKey =
        model && selected
          ? proxyNameOf(model, selected)
          : target && target.kind !== "Direct"
            ? target.name
            : null;
      const delay =
        (proxyKey ? status?.delays[proxyKey] : undefined) ??
        (target ? status?.delays[target.name] : undefined);
      const delayPending = testDelays.waiting(proxyKey ?? target?.name, delay);

      return {
        listener,
        target,
        protoLabel: TYPE_LABEL[listener.listener_type],
        endpoint: `${listener.listen}:${listener.port}`,
        strategy,
        switchable,
        nodeName,
        nodeValid,
        sourceName,
        customIfaceName,
        isActive,
        isPortFailed,
        exitInvalid,
        proxyKey,
        delay,
        delayPending,
        upRate: rate.up,
        downRate: rate.down,
        totalBytes: bytes.up + bytes.down,
      };
    });
  }, [
    listeners,
    exits,
    model,
    status,
    failedIds,
    effectiveIds,
    coreRunning,
    traffic,
    testDelays,
    t,
  ]);

  const items = useMemo(() => {
    const q = deferredSearch.trim().toLowerCase();
    if (!q) return allItems;
    return allItems.filter((vm) =>
      `${vm.listener.name} ${vm.listener.port} ${vm.endpoint} ${vm.protoLabel} ${vm.nodeName} ${vm.sourceName}`
        .toLowerCase()
        .includes(q),
    );
  }, [allItems, deferredSearch]);

  const runningCount = allItems.filter((x) => x.isActive).length;
  const subtitle = t("subtitle", { running: runningCount, total: listeners.length });

  const handlePickNode = async (node: NodeRef) => {
    if (!choosingExit) return;
    const { exit } = choosingExit;
    setChoosingExit(null);
    try {
      if (typeof exit.kind === "object" && "Group" in exit.kind) {
        await selectGroupMember.mutateAsync(exit.id, node);
      } else {
        await saveExit.mutateAsync({ ...exit, kind: { Node: { node } } });
      }
      if (model) {
        Toast.success({
          content: t("toast.switchedNode", { name: nodeLabel(model, node) }),
          duration: 1.6,
          showClose: false,
        });
      }
      if (coreRunning) {
        const nextKey = (model ? proxyNameOf(model, node) : null) ?? exit.name;
        testDelays.mutate([nextKey]);
      }
    } catch (e) {
      showError(errorMessage(e));
    }
  };

  return (
    <PageFrame
      title={t("title")}
      subtitle={subtitle}
      extra={
        <Button
          theme="solid"
          type="primary"
          icon={<IconPlus />}
          onClick={() => setEditing(newListener(model?.listeners ?? []))}
        >
          {t("addButton")}
        </Button>
      }
      toolbar={
        <FilterBar
          search={search}
          onSearchChange={setSearch}
          placeholder={t("searchPlaceholder")}
          onReset={() => setSearch("")}
        />
      }
    >
      {items.length === 0 ? (
        <FilterEmptyState
          bordered={false}
          description={deferredSearch.trim() ? t("emptyFiltered") : t("empty")}
          isFiltered={Boolean(deferredSearch.trim())}
          clearText={t("clearFilters")}
          onClearFilters={() => setSearch("")}
        />
      ) : (
        <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
          <div
            style={{
              display: "grid",
              gridTemplateColumns: LISTENER_GRID_COLUMNS,
              gap: 14,
              padding: "0 16px 2px",
            }}
          >
            <Typography.Text type="tertiary" size="small" style={{ fontSize: 11.5 }}>
              {t("columns.entry")}
            </Typography.Text>
            <Typography.Text type="tertiary" size="small" style={{ fontSize: 11.5 }}>
              {t("columns.exit")}
            </Typography.Text>
            <Typography.Text
              type="tertiary"
              size="small"
              style={{ fontSize: 11.5, textAlign: "end" }}
            >
              {t("columns.traffic")}
            </Typography.Text>
            <Typography.Text
              type="tertiary"
              size="small"
              style={{ fontSize: 11.5, textAlign: "end" }}
            >
              {t("columns.actions")}
            </Typography.Text>
          </div>
          {items.map((vm) => {
            const { listener } = vm;
            const enabled = optimisticEnabled[listener.id] ?? listener.user_enabled;
            const dotColor = vm.exitInvalid
              ? "var(--semi-color-danger)"
              : !enabled
                ? "var(--semi-color-text-3)"
                : vm.isActive || (optimisticEnabled[listener.id] === true && coreRunning)
                  ? "var(--semi-color-success)"
                  : "var(--semi-color-warning)";
            const extras = [
              vm.strategy !== vm.nodeName ? vm.strategy : "",
              vm.sourceName,
              vm.customIfaceName ? t("card.iface", { name: vm.customIfaceName }) : "",
            ].filter(Boolean);

            return (
              <Card
                key={listener.id}
                bordered
                style={{
                  borderRadius: "var(--semi-border-radius-large)",
                  opacity: enabled ? 1 : 0.76,
                  transition: "opacity 220ms ease",
                }}
                bodyStyle={{
                  padding: "12px 16px",
                  display: "grid",
                  gridTemplateColumns: LISTENER_GRID_COLUMNS,
                  alignItems: "center",
                  gap: 14,
                }}
              >
                <div style={{ display: "flex", alignItems: "flex-start", gap: 10, minWidth: 0 }}>
                  <span
                    style={{
                      width: 8,
                      height: 8,
                      borderRadius: "50%",
                      background: dotColor,
                      transition: "background-color 220ms ease",
                      marginTop: 6,
                      flexShrink: 0,
                    }}
                  />
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 2,
                      minWidth: 0,
                      flex: 1,
                    }}
                  >
                    <div style={{ display: "flex", alignItems: "center", gap: 6, minWidth: 0 }}>
                      <Typography.Text
                        strong
                        ellipsis={{ showTooltip: false }}
                        title={listener.name}
                        style={{ fontSize: 14 }}
                      >
                        {listener.name}
                      </Typography.Text>
                      {listener.routing && (
                        <Tag size="small" color="grey" style={{ flexShrink: 0 }}>
                          {t("card.routingTag")}
                        </Tag>
                      )}
                    </div>
                    <EndpointChip endpoint={vm.endpoint} protoLabel={vm.protoLabel} />
                  </div>
                </div>

                <div style={{ display: "flex", flexDirection: "column", gap: 3, minWidth: 0 }}>
                  <ExitPill
                    vm={vm}
                    coreRunning={coreRunning}
                    onPick={() => vm.target && setChoosingExit({ listener, exit: vm.target })}
                    onTest={() => vm.proxyKey && testDelays.mutate([vm.proxyKey])}
                  />
                  {vm.exitInvalid ? (
                    <Typography.Text type="danger" size="small">
                      {t("card.exitInvalid")}
                    </Typography.Text>
                  ) : extras.length > 0 ? (
                    <Typography.Text
                      type="tertiary"
                      size="small"
                      ellipsis={{ showTooltip: false }}
                      title={extras.join(" · ")}
                    >
                      {extras.join(" · ")}
                    </Typography.Text>
                  ) : null}
                </div>

                <div
                  className="tabular-nums"
                  style={{
                    display: "flex",
                    flexDirection: "column",
                    alignItems: "flex-end",
                    gap: 2,
                    whiteSpace: "nowrap",
                  }}
                >
                  <Space spacing={8} align="center">
                    <Typography.Text
                      size="small"
                      type={vm.isActive ? "secondary" : "tertiary"}
                      title={t("card.uploadRateTitle")}
                      style={{ display: "inline-flex", alignItems: "center", gap: 2 }}
                    >
                      <IconArrowUp
                        size="extra-small"
                        style={{
                          color: vm.isActive
                            ? "var(--semi-color-success)"
                            : "var(--semi-color-text-3)",
                        }}
                      />
                      <span>{vm.isActive ? formatRate(vm.upRate) : "—"}</span>
                    </Typography.Text>
                    <Typography.Text
                      size="small"
                      type={vm.isActive ? "secondary" : "tertiary"}
                      title={t("card.downloadRateTitle")}
                      style={{ display: "inline-flex", alignItems: "center", gap: 2 }}
                    >
                      <IconArrowDown
                        size="extra-small"
                        style={{
                          color: vm.isActive
                            ? "var(--semi-color-primary)"
                            : "var(--semi-color-text-3)",
                        }}
                      />
                      <span>{vm.isActive ? formatRate(vm.downRate) : "—"}</span>
                    </Typography.Text>
                  </Space>
                  <Typography.Text
                    size="small"
                    type="tertiary"
                    title={t("card.totalTrafficTitle")}
                    style={{ fontSize: 11.5 }}
                  >
                    {t("card.totalTraffic", { value: formatBytes(vm.totalBytes) })}
                  </Typography.Text>
                </div>

                <Space spacing={8} align="center" style={{ justifyContent: "flex-end" }}>
                  <ListenerActionsMenu
                    vm={vm}
                    onEdit={() => setEditing(listener)}
                    onDelete={() => {
                      setDeleteError(null);
                      setDeleting(listener);
                    }}
                  />
                  <Switch
                    size="small"
                    aria-label={t("card.enableAria", { name: listener.name })}
                    checked={enabled}
                    onChange={(checked) => toggleListener(listener, checked)}
                  />
                </Space>
              </Card>
            );
          })}
        </div>
      )}

      {editing && <ListenerFormModal listener={editing} onClose={() => setEditing(null)} />}

      {choosingExit &&
        (() => {
          const k = choosingExit.exit.kind;
          const isGroup = typeof k === "object" && "Group" in k;
          const current = isGroup
            ? k.Group.selected
            : typeof k === "object" && "Node" in k
              ? k.Node.node
              : null;
          const members: ExitMember[] | undefined = isGroup ? k.Group.members : undefined;
          return (
            <NodePickerModal
              visible
              title={t("picker.title", { name: choosingExit.listener.name })}
              value={current}
              currentValue={current}
              members={members}
              hintText={t("picker.hint")}
              onCancel={() => setChoosingExit(null)}
              onPick={(node) => void handlePickNode(node)}
            />
          );
        })()}

      <ConfirmDeleteModal
        visible={deleting !== null}
        title={t("deleteModal.title")}
        text={t("deleteModal.text", { name: deleting?.name ?? "" })}
        errorText={deleteError}
        loading={deleteListener.isPending}
        onCancel={() => {
          setDeleting(null);
          setDeleteError(null);
        }}
        onConfirm={async () => {
          if (!deleting) return;
          setDeleteError(null);
          try {
            const removedName = deleting.name;
            await deleteListener.mutateAsync(deleting.id);
            setDeleting(null);
            Toast.success({
              content: t("toast.deleted", { name: removedName }),
              duration: 1.6,
              showClose: false,
            });
          } catch (e) {
            setDeleteError(isValidationError(e) ? validationText(e.errors) : errorMessage(e));
          }
        }}
      />
    </PageFrame>
  );
}
