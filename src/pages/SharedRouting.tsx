import { RuleActionSelect } from "../components/RuleActionSelect";
import { useRef, useState } from "react";
import { Button, Card, Input, Modal, Select, Space, Switch, Typography } from "@douyinfe/semi-ui-19";
import { useModel, useSaveSharedRouting, errorMessage, isValidationError, validationText } from "../api/client";
import type { SharedRule, SharedRuleProvider, RuleAction } from "../bindings";
import { RuleFields } from "../components/SharedRuleFields";
import { InlineAlert, PageFrame, modalFixedProps } from "../components/Primitives";
import { sameRuleAction, ruleActionLabel, MAINLAND_DIRECT, MATCH_LABELS, PROVIDER_BEHAVIORS, PROVIDER_FORMATS } from "../lib/sharedRouting";

type Draft = { rules: SharedRule[]; providers: SharedRuleProvider[] };
type Edit = { kind: "rule"; index: number; item: SharedRule } | { kind: "provider"; index: number; item: SharedRuleProvider };
function sameDraft(a: Draft,b: Draft) {
  return a.rules.length===b.rules.length && a.providers.length===b.providers.length &&
    a.rules.every((r,i)=>{const v=b.rules[i];return r.enabled===v.enabled && r.matcher===v.matcher && r.value===v.value && sameRuleAction(r.action,v.action);}) &&
    a.providers.every((r,i)=>{const v=b.providers[i];return r.name===v.name && r.url===v.url && r.format===v.format && r.behavior===v.behavior && r.interval===v.interval;});
}
const newRule: SharedRule = { enabled: true, matcher: "DomainSuffix", value: "", action: "Proxy" };
const newProvider: SharedRuleProvider = { name: "", url: "", behavior: "Classical", format: "Yaml", interval: 86400 };
const options = (o: Record<string,string>) => Object.entries(o).map(([value,label]) => ({value,label}));

function sourceHost(url: string) {
  try { return new URL(url).host; } catch { return "—"; }
}

export function SharedRoutingPage() {
  const model = useModel();
  const save = useSaveSharedRouting({errorFeedback:"local"});
  const [draft,setDraft] = useState<Draft|null>(null);
  const [edit,setEdit] = useState<Edit|null>(null);
  const [tab,setTab] = useState<"rules"|"providers">("rules");
  const [error,setError] = useState("");
  const [note,setNote] = useState("");
  const savingRef = useRef(false);
  const [confirming,setConfirming] = useState(false);
  const [attach,setAttach] = useState(true);
  const [attachAction,setAttachAction] = useState<RuleAction>("Proxy");
  const current = draft ?? { rules:model.data?.shared_rules ?? [], providers:model.data?.shared_rule_providers ?? [] };
  const {rules,providers} = current;
  const locked = !model.data || save.isPending || confirming;
  const update = (d: Draft) => { setDraft(d);setError("");setNote(""); };
  const open = (e: Edit) => { setEdit(e); setError("");setAttach(true);setAttachAction("Proxy"); };
  const apply = async () => {
    if (!draft || locked || savingRef.current) return;
    savingRef.current = true;
    setConfirming(true);
    try {
      await save.mutateAsync(rules,providers);
      const fresh=await model.refetch({cancelRefetch:false});
      if (!fresh.data || fresh.isError || !sameDraft(current, {rules:fresh.data.shared_rules??[],providers:fresh.data.shared_rule_providers??[]})) {
        setError("未能确认当前规则已保存，请重试读取配置。");return;
      }
      setDraft(null);setError("");setNote("");
    } catch(e) { setError(isValidationError(e) ? validationText(e.errors) : errorMessage(e)); }
    finally { savingRef.current = false; setConfirming(false); }
  };
  const commitEdit = () => {
    if (!edit) return;
    if (edit.kind==="rule") {
      const rule={...edit.item,value:edit.item.value.trim()};
      if (!rule.value || (rule.enabled && rule.matcher==="RuleSet" && !providers.some(p=>p.name===rule.value))) {setError("请填写匹配内容或选择已导入的规则集。");return;}
      update({...current,rules:edit.index<0?[...rules,rule]:rules.map((r,i)=>i===edit.index?rule:r)});
    } else {
      const p={...edit.item,name:edit.item.name.trim(),url:edit.item.url.trim()};
      if (!/^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$/.test(p.name) || providers.some((v,i)=>i!==edit.index && v.name===p.name)) {setError("规则集名称无效或已存在。");return;}
      try {const u=new URL(p.url);if(!["http:","https:"].includes(u.protocol)||u.username||u.password||u.hash)throw new Error();} catch {setError("请输入无凭据、无片段的 HTTP(S) 地址。");return;}
      if (!Number.isInteger(p.interval)||p.interval<60||p.interval>31536000||p.format==="Mrs" && p.behavior==="Classical"){setError("请检查刷新间隔（60–31536000 秒）和格式；经典规则不支持 MRS。");return;}
      update({providers:edit.index<0?[...providers,p]:providers.map((o,i)=>i===edit.index?p:o),
        rules:edit.index<0&&attach?[...rules,{enabled:true,matcher:"RuleSet",value:p.name,action:attachAction}]:rules});
    }
    setEdit(null);
  };
  const addMainlandPreset = () => {
    const existing = (r: SharedRule) => rules.find(x=>x.matcher===r.matcher && x.value.toLowerCase()===r.value.toLowerCase());
    const extra = MAINLAND_DIRECT.filter(r=>!existing(r));
    if (extra.length) update({...current,rules:[...rules,...extra]});
    if (MAINLAND_DIRECT.some(r=>{const old=existing(r);return old && (!old.enabled || old.action!=="Direct");}))
      setNote("保留了已有的同类规则；如需直连，请检查这些规则的状态和去向。");
    else if (!extra.length) setNote("中国大陆直连规则已存在。");
  };
  const move=(i:number,d:number)=>{const next=[...rules];[next[i],next[i+d]]=[next[i+d],next[i]];update({...current,rules:next});};
  const referenced=(name:string)=>rules.some(r=>r.matcher==="RuleSet"&&r.value===name)||
    !!model.data?.listeners.some(l=>l.routing?.rules.some(r=>r.matcher==="RuleSet"&&r.value===name));
  return <PageFrame title="共享规则" subtitle="仅应用于主动继承的代理端口：端口规则 → 共享规则 → 未匹配去向。" extra={<Space>
    <Button disabled={!draft || locked} onClick={()=>{setDraft(null);setError("");setNote("");}}>还原更改</Button>
    <Button theme="solid" disabled={!draft || locked} loading={save.isPending} onClick={()=>void apply()}>保存并应用</Button>
  </Space>} toolbar={<Space><Button onClick={()=>setTab("rules")}>规则</Button><Button onClick={()=>setTab("providers")}>规则集</Button>
    <Typography.Text type="secondary">{model.data?.listeners.filter(l=>!l.managed && l.inherit_shared_rules).length ?? 0} 个代理继承{draft?" · 尚未保存":""}</Typography.Text></Space>}>
    {!edit && error && <InlineAlert type="danger" description={error}/>}
    {!edit && note && <InlineAlert type="warning" description={note}/>}
    {model.isError && <Button onClick={()=>void model.refetch()}>重试读取共享规则</Button>}
    {tab==="rules" ? <Card title="按顺序匹配" headerExtraContent={<Space>
      <Button disabled={locked} onClick={addMainlandPreset}>中国大陆直连</Button>
      <Button disabled={locked} onClick={()=>open({kind:"rule",index:-1,item:newRule})}>新增规则</Button></Space>}>
      {!rules.length && <p>还没有共享规则</p>}
      {rules.map((r,i)=><div key={i} style={{padding:"8px 0"}}><Space wrap><b>{i+1}</b><span>{MATCH_LABELS[r.matcher]} · {r.value}</span>
        <span>{ruleActionLabel(r.action,model.data)}</span><Switch aria-label={`启用第 ${i+1} 条规则`} checked={r.enabled} disabled={locked}
          onChange={enabled=>update({...current,rules:rules.map((x,j)=>i===j?{...x,enabled}:x)})}/>
        <Button disabled={locked||i===0} onClick={()=>move(i,-1)}>上移</Button><Button disabled={locked||i+1===rules.length} onClick={()=>move(i,1)}>下移</Button>
        <Button disabled={locked} onClick={()=>open({kind:"rule",index:i,item:r})}>编辑</Button>
        <Button disabled={locked} onClick={()=>update({...current,rules:rules.filter((_,j)=>j!==i)})}>删除</Button></Space></div>)}
    </Card> : <Card title="远程规则集" headerExtraContent={<Button disabled={locked} onClick={()=>open({kind:"provider",index:-1,item:newProvider})}>导入规则集</Button>}>
      {!providers.length && <p>还没有远程规则集</p>}
      {providers.map((p,i)=><div key={p.name}><Space wrap><b>{p.name}</b><span>{sourceHost(p.url)}</span><span>{PROVIDER_BEHAVIORS[p.behavior]} / {PROVIDER_FORMATS[p.format]} / {p.interval} 秒</span>
        <Button disabled={locked} onClick={()=>open({kind:"provider",index:i,item:p})}>编辑</Button>
        <Button disabled={locked||referenced(p.name)} onClick={()=>update({...current,providers:providers.filter((_,j)=>j!==i)})}>删除</Button></Space></div>)}
    </Card>}
    {edit && <Modal {...modalFixedProps("md")} visible title={edit.kind==="rule"?"编辑共享规则":"编辑规则集"} onCancel={()=>{setEdit(null);setError("");}} onOk={commitEdit} okText="确认" cancelText="取消">
      {error && <InlineAlert type="danger" description={error}/>}
      {edit.kind==="rule"? <><RuleFields model={model.data} rule={edit.item} providers={providers} onChange={r=>setEdit({...edit,item:{...edit.item,...r}})}/>
        <p><Switch aria-label="启用规则" checked={edit.item.enabled} onChange={enabled=>setEdit({...edit,item:{...edit.item,enabled}})}/> 启用规则</p></>:
        <Space vertical align="start">
          <Input aria-label="规则集名称" placeholder="规则集名称" disabled={edit.index>=0} value={edit.item.name} onChange={name=>setEdit({...edit,item:{...edit.item,name}})}/>
          <Input aria-label="远程地址" placeholder="https://example.com/rules.yaml" value={edit.item.url} onChange={url=>setEdit({...edit,item:{...edit.item,url}})}/>
          <Typography.Text type="secondary">更新时直连来源，不走代理端口；建议使用可信 HTTPS 地址。</Typography.Text>
          <Select aria-label="规则类型" value={edit.item.behavior} optionList={options(PROVIDER_BEHAVIORS)} onChange={v=>setEdit({...edit,item:{...edit.item,behavior:v as SharedRuleProvider["behavior"]}})}/>
          <Select aria-label="文件格式" value={edit.item.format} optionList={options(PROVIDER_FORMATS)} onChange={v=>setEdit({...edit,item:{...edit.item,format:v as SharedRuleProvider["format"]}})}/>
          <Input aria-label="刷新间隔（秒）" type="number" value={String(edit.item.interval)} onChange={v=>setEdit({...edit,item:{...edit.item,interval:Number(v)}})}/>
          {edit.index<0 && <Space><Switch checked={attach} aria-label="同时添加共享规则" onChange={setAttach}/>同时添加共享规则
            <RuleActionSelect model={model.data} label="规则集去向" disabled={!attach} action={attachAction} onChange={setAttachAction}/></Space>}
        </Space>}
    </Modal>}
  </PageFrame>;
}
