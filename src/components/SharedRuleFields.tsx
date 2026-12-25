import { useId } from "react";
import { useTranslation } from "react-i18next";
import { Input, Select, Space, Typography } from "@douyinfe/semi-ui-19";
import type { PortRule, SharedRuleProvider } from "../bindings";
import { RULE_ACTIONS, RULE_MATCHERS, RULE_VALUE_EXAMPLES, actionLabel, matcherLabel } from "../lib/sharedRouting";

export function RuleFields({ rule, providers, onChange }: {
  rule: PortRule; providers: SharedRuleProvider[]; onChange: (rule: PortRule) => void;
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
      : <Input aria-labelledby={id + "-value"} value={rule.value} placeholder={RULE_VALUE_EXAMPLES[rule.matcher]}
        onChange={value => onChange({ ...rule, value: value.trim() })}/>}
    <Select aria-labelledby={id + "-action"} value={rule.action} optionList={RULE_ACTIONS.map(([value]) => ({ value, label: actionLabel(value) }))}
      onChange={v => onChange({ ...rule, action: v as PortRule["action"] })} />
    {rule.matcher === "RuleSet" && !providers.length && <Typography.Text type="secondary">{t("routingEditor.emptyProviders")}</Typography.Text>}
  </Space></>;
}
