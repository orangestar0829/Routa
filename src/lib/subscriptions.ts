import { formatBackendText } from "../api/client";
import type { ApplyOutcome, ExitMember, Model, NodeRef, RuntimeStatus, Subscription } from "../bindings";
import i18n from "../i18n";
import { isAppRule, ruleLabel } from "./processRule";

export function subscriptionHostOrNull(url: string): string | null {
  try { return new URL(url).hostname || null; } catch { return null; }
}

export function subscriptionHost(url: string): string {
  return subscriptionHostOrNull(url) ?? i18n.t("subscriptions:invalidUrl");
}

export function subscriptionTime(time: number | null | undefined): string {
  if (time == null) return i18n.t("subscriptions:noRecord");
  const locale = i18n.language || "zh-CN";
  return new Date(time * 1000).toLocaleString(locale, { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });
}

export function applicationProblem(outcome: ApplyOutcome | null | undefined): string | null {
  if (!outcome || "NotRunning" in outcome) return null;
  if ("Reloaded" in outcome) {
    return outcome.Reloaded.failed_listeners.length || outcome.Reloaded.uncut
      ? i18n.t("subscriptions:applyPartial")
      : null;
  }
  if ("StopUnconfirmed" in outcome) return i18n.t("subscriptions:applyStopUnconfirmed", { error: outcome.StopUnconfirmed.error });
  if ("FailedKeptPrevious" in outcome) {
    return i18n.t("subscriptions:applyKeptPrevious", { error: outcome.FailedKeptPrevious.error });
  }
  if ("FailedClosed" in outcome) {
    return i18n.t("subscriptions:applyFailedClosed", { error: outcome.FailedClosed.error });
  }
  return i18n.t("subscriptions:applyCoreStopped", { error: outcome.FailedCoreStopped.error });
}

export function subscriptionProblem(sub: Subscription, runtime?: Pick<RuntimeStatus, "core" | "last_apply">): string | null {
  if (sub.last_result && "Failed" in sub.last_result) {
    return formatBackendText(sub.last_result.Failed.reason);
  }
  // A successful reload applies the latest model, including this subscription.
  // Keep history intact; it describes the earlier attempt, not current health.
  if (runtime?.core === "Running" && runtime.last_apply && "Reloaded" in runtime.last_apply && !applicationProblem(runtime.last_apply)) return null;
  return applicationProblem(sub.info?.history[0]?.apply);
}

/** Includes disabled consumers: deleting a source must not break a saved rule. */
export function subscriptionUsages(model: Model, id: string): string[] {
  const node = (n: NodeRef) => "subscription_id" in n && n.subscription_id === id;
  const member = (m: ExitMember) => "group" in m ? "Subscription" in m.group && m.group.Subscription === id : node(m);
  const used = new Set<string>();
  for (const exit of model.exits) {
    const k = exit.kind;
    if (typeof k === "object" && ("Node" in k ? node(k.Node.node) : k.Group.members.some(member) || !!k.Group.selected && node(k.Group.selected))) {
      for (const l of model.listeners.filter(l => l.exit === exit.id)) {
        used.add(i18n.t("subscriptions:usage.proxy", { name: l.name }));
      }
    }
  }
  model.process_routing.rules
    .filter(r => r.target && r.target !== "Direct" && node(r.target.Node))
    .forEach(r =>
      used.add(
        isAppRule(r)
          ? i18n.t("subscriptions:usage.app", { name: ruleLabel(r) })
          : i18n.t("subscriptions:usage.processRule", { name: ruleLabel(r) }),
      ),
    );
  model.node_groups
    .filter(g => g.members?.some(member))
    .forEach(g => used.add(i18n.t("subscriptions:usage.nodeGroup", { name: g.name })));
  if (model.settings.node_monitor.members.some(member)) used.add(i18n.t("subscriptions:usage.nodeMonitor"));
  return [...used];
}
