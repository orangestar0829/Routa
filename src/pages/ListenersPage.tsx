import { useMemo, useRef, useState } from "react";
import {
  Button,
  Card,
  Collapse,
  Dropdown,
  Empty,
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
  IconSearch,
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

const STRATEGY_LABEL = {
  UrlTest: "自动测速",
  Fallback: "故障转移",
  LoadBalance: "负载均衡",
  Select: "手动选择",
} as const;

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
  const optionGroups = useMemo(() => {
    if (!model) return [];
    return [
      {
        label: "订阅整组",
        children: model.subscriptions.map((s) => ({
          key: `gs:${s.id}`,
          member: { group: { Subscription: s.id } } as ExitMember,
          label: `${s.name}（整组 · ${s.nodes.length}）`,
        })),
      },
      {
        label: "自建分组",
        children: model.node_groups.map((g) => ({
          key: `gc:${g.id}`,
          member: { group: { Custom: g.id } } as ExitMember,
          label: `${g.name}（整组 · ${expandMembers(model, [{ group: { Custom: g.id } }]).length}）`,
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
        label: "手动节点",
        children: model.manual_nodes.filter((n) => !("Chain" in n.kind)).map((n) => ({
          key: `m:${n.id}`,
          member: { manual_id: n.id } as ExitMember,
          label: n.name,
        })),
      },
    ];
  }, [model, delays]);

  const flat = useMemo(() => optionGroups.flatMap((g) => g.children), [optionGroups]);
  const selectedKeys = value.map(memberKey);

  return (
    <Select
      multiple
      filter
      placeholder="选择节点或整组作为策略成员"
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
      setNameErr("请输入代理名称");
      nameInputRef.current?.scrollIntoView({ behavior: "smooth", block: "center" });
      nameInputRef.current?.focus();
      return;
    }
    const p = Number(port);
    if (!Number.isInteger(p) || p < 1 || p > 65535) {
      setPortErr("端口需在 1–65535 之间");
      portInputRef.current?.scrollIntoView({ behavior: "smooth", block: "center" });
      portInputRef.current?.focus();
      return;
    }
    const conflict = listeners.find((x) => x.id !== listener.id && x.port === p);
    if (conflict) {
      setPortErr(conflict.managed ? `端口 ${p} 已被系统代理占用` : `端口 ${p} 已被其他代理占用`);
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
          setDestErr("请选择一个出口节点");
          return;
        }
        kind = { Node: { node: singleNode } };
      } else {
        if (!members.length) {
          setDestErr("请至少添加一个策略组成员");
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
          ? `已更新代理「${nextListener.name}」`
          : `已新增代理「${nextListener.name}」`,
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
  const singleNodeLabel = singleNode && model ? nodeLabel(model, singleNode) : "选择节点";
  const groupNodeLabel =
    selectedInGroup && model ? nodeLabel(model, selectedInGroup) : "选择节点";
  const advSummary = `${allowLan ? "0.0.0.0 局域网" : "仅本机"} · ${authEnabled ? "账号认证" : "无认证"}`;

  return (
    <>
      <Modal
        visible
        title={isEdit ? "编辑代理" : "新增代理"}
        onCancel={saveProxy.isPending ? undefined : onClose}
        width={580}
        {...modalFixedProps("lg")}
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <Button disabled={saveProxy.isPending} onClick={onClose}>
              取消
            </Button>
            <Button
              theme="solid"
              type="primary"
              loading={saveProxy.isPending}
              onClick={() => void submit()}
            >
              保存
            </Button>
          </div>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
          {error && <InlineAlert type="danger" description={error} />}

          <div>
            <Typography.Text strong size="small" style={{ display: "block", marginBottom: 6 }}>
              名称
            </Typography.Text>
            <Input
              ref={nameInputRef}
              placeholder="例如：日常混合"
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
                端口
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
                协议
              </Typography.Text>
              <Select
                style={{ width: "100%" }}
                value={listenerType}
                onChange={(v) => setListenerType(v as ListenerType)}
                optionList={[
                  { value: "Mixed", label: "Mixed（HTTP + SOCKS5）" },
                  { value: "Http", label: "HTTP" },
                  { value: "Socks", label: "SOCKS5" },
                ]}
              />
            </div>
          </div>

          <div>
            <Typography.Text strong size="small" style={{ display: "block", marginBottom: 6 }}>
              流量处理
            </Typography.Text>
            <RadioGroup
              type="button"
              value={mode}
              onChange={(e) => setMode(e.target.value as "rules" | "forward" | "direct")}
            >
              <Radio value="rules">规则分流</Radio>
              <Radio value="forward">统一转发</Radio>
              <Radio value="direct">直连</Radio>
            </RadioGroup>
          </div>

          <Space><Switch aria-label="继承共享规则" checked={inherits} onChange={setInherits} />继承共享规则</Space>
          {inherits && <Typography.Text type="secondary">端口规则 → 启用的共享规则 → 未匹配去向（当前端口）</Typography.Text>}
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
                  去向类型
                </Typography.Text>
                <Select
                  style={{ width: "100%" }}
                  value={destKind}
                  onChange={(v) => {
                    setDestKind(v as "Node" | "Group");
                    setDestErr("");
                  }}
                  optionList={[
                    { value: "Node", label: "单个节点" },
                    { value: "Group", label: "策略组" },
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
                    目标节点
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
                      策略
                    </Typography.Text>
                    <Select
                      style={{ width: "100%" }}
                      value={strategy}
                      onChange={(v) => setStrategy(v as GroupStrategy)}
                      optionList={[
                        { value: "UrlTest", label: "自动测速" },
                        { value: "Fallback", label: "故障转移" },
                        { value: "LoadBalance", label: "负载均衡" },
                        { value: "Select", label: "手动选择" },
                      ]}
                    />
                  </div>
                  <div>
                    <Typography.Text
                      strong
                      size="small"
                      style={{ display: "block", marginBottom: 6 }}
                    >
                      策略成员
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
                        当前选中节点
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
                      paddingRight: 8,
                    }}
                  >
                    <span>高级选项</span>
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
                    <span>启用代理</span>
                    <Switch checked={userEnabled} onChange={setUserEnabled} />
                  </div>
                  <div
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "center",
                    }}
                  >
                    <span>允许局域网设备连接（0.0.0.0）</span>
                    <Switch checked={allowLan} onChange={setAllowLan} />
                  </div>
                  <div>
                    <Typography.Text size="small" style={{ display: "block", marginBottom: 4 }}>
                      出站网卡
                    </Typography.Text>
                    <Select
                      style={{ width: "100%" }}
                      value={iface ?? ""}
                      onChange={(v) => setIface(v ? String(v) : null)}
                      optionList={[
                        { value: "", label: "系统默认网卡" },
                        ...(status?.interfaces ?? []).map((n) => ({
                          value: n.guid,
                          label: `${n.friendly_name}${n.is_up ? "" : "（未连接）"}`,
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
                    <span>启用账号密码认证</span>
                    <Switch checked={authEnabled} onChange={setAuthEnabled} />
                  </div>
                  {authEnabled && (
                    <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 10 }}>
                      <Input placeholder="用户名" value={username} onChange={setUsername} />
                      <Input
                        placeholder="密码"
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
          title="选择目标节点"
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
          title="选择策略组默认节点"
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
  return (
    <Tooltip content="点击复制本地监听地址">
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
            marginLeft: -4,
            fontSize: 12,
            fontWeight: 400,
            color: "var(--semi-color-text-2)",
          }}
          onClick={() => {
            navigator.clipboard?.writeText(endpoint).catch(() => {});
            Toast.success({ content: `已复制地址 ${endpoint}`, duration: 1.5, showClose: false });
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
  return (
    <Dropdown
      trigger="click"
      clickToHide
      position="bottomRight"
      render={
        <Dropdown.Menu>
          <Dropdown.Item onClick={onEdit}>编辑代理</Dropdown.Item>
          <Dropdown.Divider />
          <Dropdown.Item type="danger" onClick={onDelete}>
            删除代理
          </Dropdown.Item>
        </Dropdown.Menu>
      }
    >
      <span style={{ display: "inline-flex" }} onClick={(e) => e.stopPropagation()}>
        <Button
          size="small"
          theme="borderless"
          type="tertiary"
          aria-label={`${vm.listener.name} 更多操作`}
          icon={<IconMore size="small" />}
        />
      </span>
    </Dropdown>
  );
}

export function ListenersPage() {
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
        ? STRATEGY_LABEL[group.strategy]
        : kind === "Direct"
          ? "直连"
          : kind
            ? "固定节点"
            : "未设置";

      const selected = (manualGroup ? group?.selected : null) ?? fixedNode;
      const nodeValid = !model || !selected || expandMembers(model, [selected]).length > 0;
      const nodeName =
        selected && model
          ? nodeLabel(model, selected)
          : group
            ? manualGroup
              ? "尚未选择"
              : "由内核自动选择"
            : strategy;

      const sourceName =
        selected && model
          ? "subscription_id" in selected
            ? (model.subscriptions.find((s) => s.id === selected.subscription_id)?.name ?? "")
            : "手动节点"
          : "";
      const customIfaceName = target?.interface
        ? ((status?.interfaces ?? []).find((i) => i.guid === target.interface)?.friendly_name ??
          "网卡不可用")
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
  ]);

  const items = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return allItems;
    return allItems.filter((vm) =>
      `${vm.listener.name} ${vm.listener.port} ${vm.endpoint} ${vm.protoLabel}`
        .toLowerCase()
        .includes(q),
    );
  }, [allItems, search]);

  const runningCount = allItems.filter((x) => x.isActive).length;
  const subtitle = `${runningCount} / ${listeners.length} 运行中`;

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
          content: `已切换节点为「${nodeLabel(model, node)}」`,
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
      title="代理"
      subtitle={subtitle}
      extra={
        <Button
          theme="solid"
          type="primary"
          icon={<IconPlus />}
          onClick={() => setEditing(newListener(model?.listeners ?? []))}
        >
          新增代理
        </Button>
      }
      toolbar={
        <Input
          prefix={<IconSearch />}
          placeholder="搜索代理名称或端口"
          value={search}
          onChange={setSearch}
          showClear
          style={{ maxWidth: 320 }}
        />
      }
    >
      {items.length === 0 ? (
        <div
          style={{
            height: "100%",
            minHeight: 280,
            display: "flex",
            flexDirection: "column",
            alignItems: "center",
            justifyContent: "center",
            gap: 10,
          }}
        >
          <Empty description={search.trim() ? "未找到匹配代理" : "暂无代理，点击右上角新增"} />
          {search.trim() && (
            <Button size="small" onClick={() => setSearch("")}>
              清空筛选条件
            </Button>
          )}
        </div>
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
              代理入口
            </Typography.Text>
            <Typography.Text type="tertiary" size="small" style={{ fontSize: 11.5 }}>
              出口路由
            </Typography.Text>
            <Typography.Text
              type="tertiary"
              size="small"
              style={{ fontSize: 11.5, textAlign: "right" }}
            >
              实时流量
            </Typography.Text>
            <Typography.Text
              type="tertiary"
              size="small"
              style={{ fontSize: 11.5, textAlign: "right" }}
            >
              操作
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
              vm.customIfaceName ? `网卡：${vm.customIfaceName}` : "",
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
                          分流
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
                      出口已失效，未启用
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
                      title="上传速率"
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
                      title="下载速率"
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
                    title="累计流量"
                    style={{ fontSize: 11.5 }}
                  >
                    累计 {formatBytes(vm.totalBytes)}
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
                    aria-label={`启用 ${listener.name}`}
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
              title={`切换节点 · ${choosingExit.listener.name}`}
              value={current}
              currentValue={current}
              members={members}
              hintText="单击卡片立即切换"
              onCancel={() => setChoosingExit(null)}
              onPick={(node) => void handlePickNode(node)}
            />
          );
        })()}

      <ConfirmDeleteModal
        visible={deleting !== null}
        title="删除代理"
        text={`确定删除代理「${deleting?.name ?? ""}」吗？引用它的订阅备用连接将取消；进程分流引用需先解除。`}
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
              content: `已删除代理「${removedName}」`,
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
