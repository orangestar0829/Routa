import { RuleActionSelect } from "./RuleActionSelect";
import { useModel } from "../api/client";
import { Input, Select, Space, Typography } from "@douyinfe/semi-ui-19";
import type { PortRule, SharedRuleProvider } from "../bindings";
import { ruleMatcherHint, RULE_MATCHERS, RULE_VALUE_EXAMPLES } from "../lib/sharedRouting";

export function RuleFields({ rule, providers, onChange }: {
  rule: PortRule; providers: SharedRuleProvider[]; onChange: (rule: PortRule) => void;
}) {
  const {data:model}=useModel();
  return <Space wrap>
    <Select aria-label="匹配类型" value={rule.matcher} optionList={RULE_MATCHERS.map(([value, label]) => ({ value, label }))}
      onChange={v => onChange({ ...rule, matcher: v as PortRule["matcher"], value: v === "RuleSet" || rule.matcher === "RuleSet" ? "" : rule.value })} />
    {rule.matcher === "RuleSet" ? <Select aria-label="匹配内容" placeholder="选择规则集" value={rule.value || undefined}
      optionList={providers.map(p => ({ value: p.name, label: p.name }))}
      onChange={v => onChange({ ...rule, value: String(v) })}/>
      : <Input aria-label="匹配内容" value={rule.value} placeholder={RULE_VALUE_EXAMPLES[rule.matcher]}
        onChange={value => onChange({ ...rule, value })}/>}
    <RuleActionSelect model={model} action={rule.action} onChange={action=>onChange({...rule,action})}/>
    {ruleMatcherHint(rule.matcher) && <Typography.Text type="secondary">{ruleMatcherHint(rule.matcher)}</Typography.Text>}
    {rule.matcher === "RuleSet" && !providers.length && <Typography.Text type="secondary">请先在「共享规则」导入规则集。</Typography.Text>}
  </Space>;
}
