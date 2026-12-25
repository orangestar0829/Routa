import i18n from "../i18n";
import { isWindowsPlatform } from "./processRule";
import type { ExitMember, Model, RuleAction, RuleMatch, RuleProviderBehavior, RuleProviderFormat, RuleUnavailable, SharedRule } from "../bindings";
import { isGroupMember, memberKey, nodeLabel } from "./refs";

export type BaseRuleAction = Extract<RuleAction, string>;
export type DraftRuleAction = BaseRuleAction | { Target: { target: ExitMember | null; unavailable?: RuleUnavailable } };
export type RuleActionKind = BaseRuleAction | "Target";

export const MATCH_LABELS: Record<RuleMatch, string> = {
  DomainSuffix: "域名后缀",
  Domain: "完整域名",
  DomainKeyword: "DOMAIN-KEYWORD",
  Ipv4Cidr: "IPv4 CIDR",
  Ipv6Cidr: "IPv6 CIDR",
  Geosite: "GEOSITE",
  Geoip: "GEOIP",
  ProcessName: "PROCESS-NAME",
  ProcessPath: "PROCESS-PATH",
  RuleSet: "RULE-SET",
};

export const RULE_MATCHERS = Object.entries(MATCH_LABELS) as [RuleMatch, string][];

export const ACTION_LABELS: Record<BaseRuleAction, string> = { Proxy: "代理", Direct: "直连", Reject: "阻断" };
export const RULE_ACTIONS = Object.entries(ACTION_LABELS) as [BaseRuleAction, string][];

export const RULE_VALUE_EXAMPLES: Record<RuleMatch, string> = {
  Domain: "www.example.com",
  DomainSuffix: "example.com",
  DomainKeyword: "example",
  Ipv4Cidr: "192.0.2.0/24",
  Ipv6Cidr: "2001:db8::/32",
  Geosite: "cn",
  Geoip: "CN",
  ProcessName: "Example.exe",
  ProcessPath: "C:\\Program Files\\Example\\Example.exe",
  RuleSet: "规则集名称",
};

export function ruleValueExample(matcher: RuleMatch): string {
  if (!isWindowsPlatform()) {
    if (matcher === "ProcessName") return "curl";
    if (matcher === "ProcessPath") return "/usr/bin/curl";
  }
  if (matcher === "RuleSet") return i18n.t("common:routingEditor.providerPlaceholder");
  return RULE_VALUE_EXAMPLES[matcher];
}

export function completeRuleAction(action: DraftRuleAction): action is RuleAction {
  return typeof action === "string" || action.Target.target !== null;
}

export function ruleActionKind(action: DraftRuleAction): RuleActionKind {
  return typeof action === "string" ? action : "Target";
}

export const targetUnavailable = (action: Extract<DraftRuleAction, object>): RuleUnavailable =>
  action.Target.unavailable ?? "Reject";

export function ruleActionLabel(action: DraftRuleAction, model: Model | undefined): string {
  if (typeof action === "string") return actionLabel(action);
  const member = action.Target.target;
  if (!member) return i18n.t("common:primitives.selectNode");
  if (!model) return i18n.t("common:primitives.selectNode");
  if (!isGroupMember(member)) return nodeLabel(model, member);
  if ("Subscription" in member.group) {
    const id = member.group.Subscription;
    const source = model.subscriptions.find((s) => s.id === id);
    return source ? source.name + " · " + i18n.t("common:nav.subscriptions") : i18n.t("common:errors.unknownNode");
  }
  const id = member.group.Custom;
  const group = model.node_groups.find((g) => g.id === id);
  return group ? group.name : i18n.t("common:errors.unknownNode");
}

export function sameRuleAction(a: RuleAction, b: RuleAction): boolean {
  if (typeof a === "string" || typeof b === "string") return a === b;
  return memberKey(a.Target.target) === memberKey(b.Target.target) && targetUnavailable(a) === targetUnavailable(b);
}

export const PROVIDER_BEHAVIORS: Record<RuleProviderBehavior, string> = {
  Domain: "域名",
  IpCidr: "IP 网段",
  Classical: "经典规则",
};

export const PROVIDER_FORMATS: Record<RuleProviderFormat, string> = {
  Yaml: "YAML",
  Text: "纯文本",
  Mrs: "MRS",
};

export const MAINLAND_DIRECT: readonly SharedRule[] = [
  { enabled: true, matcher: "Geosite", value: "cn", action: "Direct" },
  { enabled: true, matcher: "Geoip", value: "CN", action: "Direct" },
];


export const actionLabel = (action: BaseRuleAction) => i18n.t(`common:routingEditor.action${action}`);
export const matcherLabel = (matcher: RuleMatch) =>
  matcher === "Domain" || matcher === "DomainSuffix" || matcher === "Ipv4Cidr"
    ? i18n.t(`common:routingEditor.matcher${matcher}`)
    : MATCH_LABELS[matcher];
