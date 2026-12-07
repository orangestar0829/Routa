import { useRef, useState } from "react";
import { Button, Checkbox, Input, Modal, Select, TextArea, Typography } from "@douyinfe/semi-ui-19";
import type { ApplyOutcome, DnsProtection, Model, RuntimeStatus } from "../bindings";
import { canBeChainHop, chainProblem } from "../lib/proxyChain";
import { nodeLabel } from "../lib/refs";
import { InlineAlert } from "./Primitives";

const DEFAULT: DnsProtection = {
  enabled: false, proxy_exit: null, direct_dns: "223.5.5.5",
  proxy_doh: "https://1.1.1.1/dns-query", bootstrap_dns: "https://223.5.5.5/dns-query",
  direct_suffixes: [], direct_geosite_cn: false, tun_fake_ip: false,
};

function exitOptions(model: Model) {
  return model.exits.flatMap(({ kind, id, name }) => {
    if (typeof kind !== "object" || !("Node" in kind) || name.startsWith("__")) return [];
    const ref = kind.Node.node;
    const manual = "manual_id" in ref && model.manual_nodes.find(n => n.id === ref.manual_id);
    const valid = manual && "Chain" in manual.kind
      ? !chainProblem(model, manual.kind.Chain) : canBeChainHop(model, ref);
    if (!valid) return [];
    const listener = model.listeners.find(l => l.exit === id);
    return [{ value: id, label: listener ? `${listener.name} · ${nodeLabel(model, ref)}` : name }];
  });
}

type Props = {
  model: Model; status?: RuntimeStatus; busy: boolean;
  save: (profile: DnsProtection) => Promise<ApplyOutcome>;
  describeError: (error: unknown) => string;
};

export function DnsDiversion({model, status, busy, save, describeError}: Props) {
  const config = model.settings.dns_protection ?? DEFAULT;
  const [draft, setDraft] = useState<DnsProtection | null>(null);
  const [suffixes, setSuffixes] = useState("");
  const [error, setError] = useState("");
  const pending = useRef(false);
  const exits = exitOptions(model);
  const inTun = !!status?.tun_mode && status.tun_mode !== "Off";
  const savedExit = exits.find(x => x.value === config.proxy_exit);
  // last_apply is global. Enabling DNS requires an exit and switching it off
  // preserves that exit, so a never-configured profile cannot have a pending disable.
  const hasDnsHistory = config.enabled || config.proxy_exit != null;
  const failed = hasDnsHistory && !!status?.last_apply && !("Reloaded" in status.last_apply);
  const protectedTun = config.tun_fake_ip && model.settings.dns_mode !== "System";
  const state = failed ? "已保存，未确认生效" : !config.enabled ? "已关闭" : inTun && !protectedTun ? "TUN 正在使用其原有 DNS 设置" : !savedExit ||
    (config.proxy_exit && status?.health?.exits?.[config.proxy_exit]?.status !== undefined &&
      status.health.exits[config.proxy_exit]?.status !== "Ok") ? "出口不可用，不会改走直连"
    : status?.core !== "Running" ? "已保存，未确认生效" : `代理 DNS 出口：${savedExit.label}`;
  const open = () => { setError(""); setSuffixes(config.direct_suffixes.join("\n")); setDraft({...config}); };
  async function submit() {
    if (!draft || pending.current) return;
    const current = draft.proxy_exit;
    if (draft.enabled && !exits.some(e => e.value === current) &&
      !(config.enabled && config.proxy_exit === current && (!draft.tun_fake_ip || config.tun_fake_ip))) {
      setError("请选择支持的固定节点或代理链出口"); return;
    }
    pending.current = true;
    setError("");
    try {
      const result = await save({...draft, proxy_doh: draft.proxy_doh.trim(),
        direct_dns: draft.direct_dns.trim(), bootstrap_dns: draft.bootstrap_dns.trim(),
        direct_suffixes: suffixes.split(/[\s,，]+/).filter(Boolean)});
      if (!("Reloaded" in result)) {
        setError("配置已保存，但内核未确认应用；请检查内核状态后重试。"); return;
      }
      setDraft(null);
    } catch (e) { setError(describeError(e)); }
    finally { pending.current = false; }
  }
  const change = <K extends keyof DnsProtection>(k: K, v: DnsProtection[K]) =>
    setDraft(d => d ? {...d, [k]: v} : null);
  return <section aria-label="DNS 分流">
    <Typography.Title heading={6}>DNS 分流</Typography.Title>
    <div style={{display:"flex",justifyContent:"space-between",alignItems:"center",gap:12}}>
      <Typography.Text type="secondary">{state}</Typography.Text>
      <Button disabled={busy} onClick={open}>配置 DNS 分流</Button>
    </div>
    {draft && <Modal visible title="配置 DNS 分流" width={560} okText="保存"
      confirmLoading={busy} cancelButtonProps={{disabled:busy}} onOk={() => void submit()}
      onCancel={() => {if (!pending.current) setDraft(null);}}>
      <div style={{display:"grid", gap:12}}>
        <Checkbox checked={draft.enabled} disabled={busy} onChange={e => change("enabled", !!e.target.checked)}>启用 DNS 分流</Checkbox>
        <Typography.Text type="secondary">普通代理端口共用这份 DNS 策略；不修改 Windows DNS，也不自动开启 TUN。保存有效策略会重启内核，现有连接将重连。</Typography.Text>
        <Checkbox checked={draft.tun_fake_ip} disabled={busy || !draft.enabled}
          onChange={e => change("tun_fake_ip",!!e.target.checked)}>TUN 使用 DNS 分流（Fake-IP）</Checkbox>
        <Typography.Text type="secondary">仅在已启用的手动或应用 TUN 使用 Fake-IP 时生效；若选择「系统 DNS」，仍沿用系统 DNS。</Typography.Text>
        <label>代理 DNS 出口<Select aria-label="代理 DNS 出口" style={{width:"100%"}}
          disabled={busy || !draft.enabled} placeholder="选择固定节点或代理链出口" optionList={exits}
          value={draft.proxy_exit ?? undefined} onChange={v => change("proxy_exit",String(v))}/></label>
        {([["proxy_doh","代理 DoH（HTTPS、IP 地址和路径）"],["direct_dns","直连 DNS"],["bootstrap_dns","代理节点域名解析 DNS"]] as const).map(([key,label]) =>
          <label key={key}>{label}<Input aria-label={label} value={draft[key]} disabled={busy || !draft.enabled}
            onChange={v => change(key,v)}/></label>)}
        <label>直连域名后缀（每行一个）<TextArea aria-label="直连域名后缀" value={suffixes}
          disabled={busy || !draft.enabled} onChange={setSuffixes}/></label>
        <Checkbox checked={draft.direct_geosite_cn} disabled={busy || !draft.enabled}
          onChange={e => change("direct_geosite_cn",!!e.target.checked)}>中国域名使用直连 DNS（需 geosite 数据）</Checkbox>
        {error && <InlineAlert type="danger" description={error}/>}
      </div>
    </Modal>}
  </section>;
}
