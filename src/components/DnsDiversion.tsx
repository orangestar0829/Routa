import { useId, useRef, useState } from "react";
import { Button, Checkbox, Input, Modal, Select, TextArea, Typography } from "@douyinfe/semi-ui-19";
import type { ApplyOutcome, DnsProtection, Model, RuntimeStatus } from "../bindings";
import { canBeChainHop, chainProblem } from "../lib/proxyChain";
import { nodeLabel } from "../lib/refs";
import { InlineAlert, modalFixedProps } from "./Primitives";
import { useTranslation } from "react-i18next";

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
  const { t } = useTranslation("settings");
  const { t: commonT } = useTranslation("common");
  const tr = (key: keyof typeof import("../i18n/locales/en-US/settings.json").dnsDiversion) => t(("dnsDiversion." + key) as "dnsDiversion.title");
  const id = useId();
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
  const protectedTun = config.tun_fake_ip && model.settings.dns_mode === "FakeIp";
  const state = failed ? tr("savedPending") : !config.enabled ? tr("off") : inTun && !protectedTun ? tr("legacyTunDns") : !savedExit ||
    (config.proxy_exit && status?.health?.exits?.[config.proxy_exit]?.status !== undefined &&
      status.health.exits[config.proxy_exit]?.status !== "Ok") ? tr("exitUnavailable")
    : status?.core !== "Running" ? tr("savedPending") : t("dnsDiversion.activeExit", { name: savedExit.label });
  const open = () => { setError(""); setSuffixes(config.direct_suffixes.join("\n")); setDraft({...config}); };
  async function submit() {
    if (!draft || pending.current) return;
    const current = draft.proxy_exit;
    if (draft.enabled && !exits.some(e => e.value === current) &&
      !(config.enabled && config.proxy_exit === current && (!draft.tun_fake_ip || config.tun_fake_ip))) {
      setError(tr("selectExitError")); return;
    }
    pending.current = true;
    setError("");
    try {
      const result = await save({...draft, proxy_doh: draft.proxy_doh.trim(),
        direct_dns: draft.direct_dns.trim(), bootstrap_dns: draft.bootstrap_dns.trim(),
        direct_suffixes: suffixes.split(/[\s,，]+/).filter(Boolean)});
      if (!("Reloaded" in result)) {
        setError(tr("unconfirmedSave")); return;
      }
      setDraft(null);
    } catch (e) { setError(describeError(e)); }
    finally { pending.current = false; }
  }
  const change = <K extends keyof DnsProtection>(k: K, v: DnsProtection[K]) =>
    setDraft(d => d ? {...d, [k]: v} : null);
  return <section aria-label={tr("title")}>
    <Typography.Title heading={6}>{tr("title")}</Typography.Title>
    <div style={{display:"flex",justifyContent:"space-between",alignItems:"center",gap:12}}>
      <Typography.Text type="secondary">{state}</Typography.Text>
      <Button disabled={busy} onClick={open}>{tr("configure")}</Button>
    </div>
    {draft && <Modal {...modalFixedProps("md")} visible title={tr("configure")} width={560} okText={commonT("actions.save")}
      confirmLoading={busy} cancelButtonProps={{disabled:busy}} onOk={() => void submit()}
      onCancel={() => {if (!pending.current) setDraft(null);}}>
      <div style={{display:"grid", gap:12}}>
        <Checkbox checked={draft.enabled} disabled={busy} onChange={e => change("enabled", !!e.target.checked)}>{tr("enable")}</Checkbox>
        <Typography.Text type="secondary">{tr("intro")}</Typography.Text>
        <Checkbox checked={draft.tun_fake_ip} disabled={busy || !draft.enabled}
          onChange={e => change("tun_fake_ip", !!e.target.checked)}>{tr("tunFakeIp")}</Checkbox>
        <Typography.Text type="secondary">{tr("tunFakeIpDescription")}</Typography.Text>
        <label><span id={id + "-exit"}>{tr("proxyExit")}</span><Select aria-labelledby={id + "-exit"} style={{width:"100%"}}
          disabled={busy || !draft.enabled} placeholder={tr("exitPlaceholder")} optionList={exits}
          value={draft.proxy_exit ?? undefined} onChange={v => change("proxy_exit",String(v))}/></label>
        {([["proxy_doh",tr("proxyDoh")],["direct_dns",tr("directDns")],["bootstrap_dns",tr("bootstrapDns")]] as const).map(([key,label]) =>
          <label key={key}>{label}<Input aria-label={label} value={draft[key]} disabled={busy || !draft.enabled}
            onChange={v => change(key,v)}/></label>)}
        <label>{tr("suffixes")}<TextArea aria-label={tr("suffixes")} value={suffixes}
          disabled={busy || !draft.enabled} onChange={setSuffixes}/></label>
        <Checkbox checked={draft.direct_geosite_cn} disabled={busy || !draft.enabled}
          onChange={e => change("direct_geosite_cn",!!e.target.checked)}>{tr("domesticDomains")}</Checkbox>
        {error && <InlineAlert type="danger" description={error}/>}
      </div>
    </Modal>}
  </section>;
}
