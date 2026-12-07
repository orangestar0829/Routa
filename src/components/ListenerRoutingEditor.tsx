import { RuleFields } from "./SharedRuleFields";
import { ruleActionLabel, MATCH_LABELS } from "../lib/sharedRouting";
import { useRef, useState } from "react";
import { Button, Collapse, Input, Modal, Select, Toast, Typography } from "@douyinfe/semi-ui-19";
import { IconArrowDown, IconArrowUp, IconDelete, IconPlus } from "@douyinfe/semi-icons";
import type { Listener, PortRule, RuleAction, SharedRule, SharedRuleProvider } from "../bindings";
import { errorMessage, isValidationError, useModel, useSaveListener, validationText } from "../api/client";
import { InlineAlert, modalFixedProps, scrollExpandedIntoView } from "./Primitives";

export function isValidCidr(v: string): boolean {
  const m = v.match(/^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})\/(\d{1,2})$/);
  if (!m) return false;
  const octets = m.slice(1, 5).map(Number);
  const prefix = Number(m[5]);
  return octets.every((o) => o >= 0 && o <= 255) && prefix >= 0 && prefix <= 32;
}

/** Returns an error message for the first invalid rule, or null. */
export function validateRules(rules: PortRule[]): string | null {
  for (let i = 0; i < rules.length; i++) {
    const v = rules[i].value.trim();
    if (!v) return `第 ${i + 1} 条规则的匹配内容不能为空`;
    if (rules[i].matcher === "Ipv4Cidr" && !isValidCidr(v)) {
      return `第 ${i + 1} 条规则「${v}」不是有效的 IPv4 CIDR（例如 192.168.0.0/16）`;
    }
  }
  return null;
}

export function ListenerRoutingEditor({
  rules,
  unmatched,
  inherited = [],
  providers = [],
  onRulesChange,
  onUnmatchedChange,
}: {
  inherited?: SharedRule[];
  providers?: SharedRuleProvider[];
  rules: PortRule[];
  unmatched: RuleAction;
  onRulesChange: (rules: PortRule[]) => void;
  onUnmatchedChange: (action: RuleAction) => void;
}) {
  const {data:model}=useModel();
  const [probeInput, setProbeInput] = useState("");
  const [probeResult, setProbeResult] = useState("");
  const verifyCollapseRef = useRef<HTMLDivElement>(null);

  const updateRules = (next: PortRule[]) => {
    onRulesChange(next);
    setProbeResult("");
  };

  const moveRule = (index: number, delta: -1 | 1) => {
    const target = index + delta;
    if (target < 0 || target >= rules.length) return;
    const copy = [...rules];
    [copy[index], copy[target]] = [copy[target], copy[index]];
    updateRules(copy);
  };

  const verifyRule = () => {
    const input = probeInput.trim().toLowerCase();
    if (!input) return;
    for (const { rule, source } of [...rules.map(rule => ({rule, source: "端口规则"})), ...inherited.map(rule => ({rule, source: "共享规则"}))]) {
      const v = rule.value.trim().toLowerCase();
      let hit = false;
      if (rule.matcher === "Domain") hit = input === v;
      else if (rule.matcher === "DomainSuffix") hit = input === v || input.endsWith("." + v);
      else if (rule.matcher === "DomainKeyword") hit = input.includes(v);
      else if (rule.matcher === "Ipv4Cidr" && isValidCidr(v) && isValidCidr(input + "/32")) {
        const [ip, prefix] = v.split("/");
        const num = (s: string) => s.split(".").reduce((a, b) => (a * 256 + Number(b)) >>> 0, 0);
        const bits = Number(prefix);
        hit = bits === 0 || (num(input) >>> (32 - bits)) === (num(ip) >>> (32 - bits));
      } else {
        setProbeResult(source + "的 " + MATCH_LABELS[rule.matcher] + " 由内核匹配，此处无法离线验证。");
        return;
      }
      if (hit) { setProbeResult("匹配 " + source + "：" + rule.value + " → " + ruleActionLabel(rule.action,model)); return; }
    }
    setProbeResult("未匹配规则 → " + ruleActionLabel(unmatched,model));
  };

  return (
        <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <Typography.Text strong size="small">
              按顺序匹配规则
            </Typography.Text>
            <Button
              size="small"
              icon={<IconPlus />}
              onClick={() =>
                updateRules([
                  ...rules,
                  { matcher: "DomainSuffix", value: "", action: "Proxy" },
                ])
              }
            >
              添加规则
            </Button>
          </div>
          {rules.map((r, i) => (
            <div
              key={i}
              style={{
                display: "grid",
                gridTemplateColumns: "minmax(0, 1fr) 26px 26px 28px",
                gap: 6,
                alignItems: "center",
              }}
            >
              <RuleFields rule={r} providers={providers} onChange={next => updateRules(rules.map((x, j) => i === j ? next : x))} />
              <Button
                size="small"
                theme="borderless"
                type="tertiary"
                aria-label="上移规则"
                disabled={i === 0}
                icon={<IconArrowUp size="small" />}
                onClick={() => moveRule(i, -1)}
              />
              <Button
                size="small"
                theme="borderless"
                type="tertiary"
                aria-label="下移规则"
                disabled={i === rules.length - 1}
                icon={<IconArrowDown size="small" />}
                onClick={() => moveRule(i, 1)}
              />
              <Button
                size="small"
                theme="borderless"
                type="danger"
                aria-label="移除规则"
                icon={<IconDelete size="small" />}
                onClick={() => updateRules(rules.filter((_, j) => j !== i))}
              />
            </div>
          ))}
          <div>
            <Typography.Text type="secondary" size="small" style={{ display: "block", marginBottom: 4 }}>
              未匹配去向
            </Typography.Text>
            <Select
              style={{ width: 160 }}
              value={typeof unmatched === "string" ? unmatched : "Reject"}
              onChange={(v) => {
                onUnmatchedChange(v as RuleAction);
                setProbeResult("");
              }}
              optionList={[
                { value: "Proxy", label: "代理" },
                { value: "Direct", label: "直连" },
                { value: "Reject", label: "阻断" },
              ]}
            />
          </div>
          <div ref={verifyCollapseRef}>
            <Collapse
              onChange={(keys) => {
                if (Array.isArray(keys) ? keys.length > 0 : Boolean(keys)) {
                  scrollExpandedIntoView(verifyCollapseRef.current);
                }
              }}
            >
              <Collapse.Panel header="验证规则" itemKey="verify">
                <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
                  <Input
                    placeholder="输入域名或 IPv4 地址后回车，例如 api.openai.com"
                    value={probeInput}
                    onChange={setProbeInput}
                    onEnterPress={verifyRule}
                    style={{ flex: 1 }}
                  />
                  <Button onClick={verifyRule}>
                    验证
                  </Button>
                </div>
                {probeResult && (
                  <Typography.Text strong style={{ display: "block", marginTop: 8, color: "#0071E6" }}>
                    {probeResult}
                  </Typography.Text>
                )}
              </Collapse.Panel>
            </Collapse>
          </div>
        </div>
  );
}

/** Edits only the routing rules of a listener (used for the managed 系统代理 entry). */
export function ListenerRulesModal({
  listener,
  onClose,
}: {
  listener: Listener;
  onClose: () => void;
}) {
  const save = useSaveListener();
  const { data: model } = useModel();
  const [rules, setRules] = useState<PortRule[]>(listener.routing?.rules ?? []);
  const [unmatched, setUnmatched] = useState<RuleAction>(listener.routing?.unmatched ?? "Proxy");
  const [error, setError] = useState("");

  const submit = async () => {
    const ruleErr = validateRules(rules);
    if (ruleErr) {
      setError(ruleErr);
      return;
    }
    setError("");
    try {
      await save.mutateAsync({
        ...listener,
        routing: rules.length > 0 ? { rules, unmatched } : null,
      });
      Toast.success({ content: "已保存分流规则", duration: 1.6, showClose: false });
      onClose();
    } catch (e) {
      setError(isValidationError(e) ? validationText(e.errors) : errorMessage(e));
    }
  };

  return (
    <Modal
      {...modalFixedProps("lg")}
      visible
      title="系统代理 · 分流规则"
      width={580}
      onCancel={save.isPending ? undefined : onClose}
      footer={
        <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
          <Button disabled={save.isPending} onClick={onClose}>
            取消
          </Button>
          <Button theme="solid" type="primary" loading={save.isPending} onClick={() => void submit()}>
            保存
          </Button>
        </div>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
        {error && <InlineAlert type="danger" description={error} />}
        <ListenerRoutingEditor
          providers={model?.shared_rule_providers ?? []}
          rules={rules}
          unmatched={unmatched}
          onRulesChange={setRules}
          onUnmatchedChange={setUnmatched}
        />
      </div>
    </Modal>
  );
}