import { useMemo } from "react";
import { Select, Space, Typography } from "@douyinfe/semi-ui-19";
import type { ExitMember, Model, RuleAction, RuleUnavailable } from "../bindings";
import { RULE_ACTIONS, ruleActionLabel } from "../lib/sharedRouting";
import { memberKey } from "../lib/refs";

export function RuleActionSelect({action,model,onChange,disabled, label="处理方式"}:{
  action:RuleAction;model:Model|undefined;onChange:(a:RuleAction)=>void;disabled?:boolean;label?:string;
}) {
  const targets=useMemo(()=>{
    const items:{ref:ExitMember;label:string}[]=[];
    for(const sub of model?.subscriptions??[]) {
      items.push({ref:{group:{Subscription:sub.id}},label:`订阅整组 · ${sub.name}`});
      for(const n of sub.nodes)items.push({ref:{subscription_id:sub.id,name:n.name},label:`${sub.name} / ${n.name}`});
    }
    for(const g of model?.node_groups??[])items.push({ref:{group:{Custom:g.id}},label:`自建组 · ${g.name}`});
    for(const n of model?.manual_nodes??[])items.push({ref:{manual_id:n.id},label:`手动 / ${n.name}`});
    return items.map(t=>({...t,value:"target:"+memberKey(t.ref)}));
  },[model]);
  const value=typeof action==="string"?action:"target:"+memberKey(action.Target.target);
  const options=[...RULE_ACTIONS.map(([value,label])=>({value:String(value),label})),...targets.map(({value,label})=>({value,label:"指定："+label}))];
  if(typeof action!=="string"&&!targets.some(t=>t.value===value))options.push({value,label:ruleActionLabel(action,model)+"（不可用）"});
  return <Space wrap><Select aria-label={label} value={value} filter disabled={disabled} optionList={options}
    onChange={v=>{const t=targets.find(t=>t.value===v);if(t)onChange({Target:{target:t.ref,unavailable:typeof action==="string"?"Reject":action.Target.unavailable??"Reject"}});
      else if(v==="Proxy"||v==="Direct"||v==="Reject")onChange(v);}}/>
    {typeof action!=="string" && <>
      <Select aria-label="所选出口不可用时" disabled={disabled} value={action.Target.unavailable??"Reject"}
        optionList={[{value:"Reject",label:"不可用时阻断"},{value:"Direct",label:"不可用时直连"}]}
        onChange={v=>onChange({Target:{...action.Target,unavailable:v as RuleUnavailable}})}/>
      {action.Target.unavailable==="Direct" && <Typography.Text type="warning">所选出口不可用时流量会直连。</Typography.Text>}
    </>}
  </Space>;
}
