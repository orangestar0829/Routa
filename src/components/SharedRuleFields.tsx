import { RuleActionSelect } from "./RuleActionSelect";
import { useId } from "react";
import { useTranslation } from "react-i18next";
import { Input, Select, Space, Typography } from "@douyinfe/semi-ui-19";
import type { Model, PortRule, SharedRuleProvider } from "../bindings";
import { RULE_MATCHERS, ruleValueExample, matcherLabel } from "../lib/sharedRouting";

export function RuleFields({ rule, providers, model, onChange }: {
  model?: Model; rule: PortRule; providers: SharedRuleProvider[]; onChange: (rule: PortRule) => void;
}) {
  const { t } = useTranslation("common");
  const id = useId();
  return <><span hidden id={id + "-match"}>{t("routingEditor.matcherLabel")}</span>
    <span hidden id={id + "-value"}>{t("routingEditor.valueLabel")}</span>
    <span hidden id={id + "-action"}>{t("routingEditor.actionLabel")}</span>
    <Space wrap>
    <Select aria-labelledby={id + "-match"} value={rule.matcher} optionList={RULE_MATCHERS.map(([value]) => ({ value, label: matcherLabel(value) }))}
      onChange={v => onChange({ ...rule, matcher: v as PortRule["matcher"], value: v === "RuleSet" || rule.matcher === "RuleSet" ? "" : rule.value })} />
    {rule.matcher === "RuleSet" ? <Select aria-labelledby={id + "-value"} placeholder={t("routingEditor.providerPlaceholder")} value={rule.value || undefined}
      optionList={providers.map(p => ({ value: p.name, label: p.name }))}
      onChange={v => onChange({ ...rule, value: String(v) })}/>
      : <Input aria-labelledby={id + "-value"} value={rule.value} placeholder={ruleValueExample(rule.matcher)}
        onChange={value => onChange({ ...rule, value: value.trim() })}/>}
    <RuleActionSelect model={model} labelId={id + "-action"} action={rule.action} onChange={action=>onChange({...rule,action})}/>
    {rule.matcher === "RuleSet" && !providers.length && <Typography.Text type="secondary">{t("routingEditor.emptyProviders")}</Typography.Text>}
  </Space></>;
}
