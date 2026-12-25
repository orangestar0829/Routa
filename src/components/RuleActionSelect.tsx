import { useId, useMemo } from "react";
import { useTranslation } from "react-i18next";
import { Select, Space, Typography } from "@douyinfe/semi-ui-19";
import type { ExitMember, Model, RuleAction, RuleUnavailable } from "../bindings";
import { RULE_ACTIONS, actionLabel, ruleActionLabel } from "../lib/sharedRouting";
import { memberKey } from "../lib/refs";

export function RuleActionSelect({ action, model, onChange, disabled, label, labelId }: {
  action: RuleAction; model: Model | undefined; onChange: (a: RuleAction) => void;
  disabled?: boolean; label?: string; labelId?: string;
}) {
  const { t } = useTranslation("common");
  const id = useId();
  const targets = useMemo(() => {
    const items: { ref: ExitMember; label: string }[] = [];
    for (const sub of model?.subscriptions ?? []) {
      items.push({ ref: { group: { Subscription: sub.id } }, label: t("nav.subscriptions") + " · " + sub.name });
      for (const n of sub.nodes) items.push({ ref: { subscription_id: sub.id, name: n.name }, label: sub.name + " / " + n.name });
    }
    for (const g of model?.node_groups ?? []) items.push({ ref: { group: { Custom: g.id } }, label: g.name });
    for (const n of model?.manual_nodes ?? []) items.push({ ref: { manual_id: n.id }, label: n.name });
    return items.map(item => ({ ...item, value: "target:" + memberKey(item.ref) }));
  }, [model, t]);
  const value = typeof action === "string" ? action : "target:" + memberKey(action.Target.target);
  const options = [
    ...RULE_ACTIONS.map(([value]) => ({ value: String(value), label: actionLabel(value) })),
    ...targets.map(({ value, label }) => ({ value, label: t("routingEditor.targetAction") + ": " + label })),
  ];
  if (typeof action !== "string" && !targets.some(target => target.value === value))
    options.push({ value, label: ruleActionLabel(action, model) + " · " + t("errors.unknownNode") });
  return <>
    {!labelId && <span hidden id={id + "-action"}>{label || t("routingEditor.actionLabel")}</span>}
    <Space wrap><Select aria-labelledby={labelId || id + "-action"} value={value} filter disabled={disabled} optionList={options}
      onChange={v => {
        const target = targets.find(item => item.value === v);
        if (target) onChange({ Target: { target: target.ref, unavailable: typeof action === "string" ? "Reject" : action.Target.unavailable ?? "Reject" } });
        else if (v === "Proxy" || v === "Direct" || v === "Reject") onChange(v);
      }}/>
      {typeof action !== "string" && <>
        <span hidden id={id + "-fault"}>{t("routingForm.onFaultLabel")}</span>
        <Select aria-labelledby={id + "-fault"} disabled={disabled} value={action.Target.unavailable ?? "Reject"}
          optionList={[{value:"Reject",label:t("routingForm.faultBlock")},{value:"Direct",label:t("routingForm.faultDirect")}]}
          onChange={v=>onChange({Target:{...action.Target,unavailable:v as RuleUnavailable}})}/>
        {action.Target.unavailable === "Direct" && <Typography.Text type="warning">{t("routingEditor.targetDirectWarning")}</Typography.Text>}
      </>}
    </Space>
  </>;
}
