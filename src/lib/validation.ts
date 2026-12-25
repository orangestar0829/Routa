import type {
  DanglingTarget,
  ExePathProblem,
  IntervalField,
  NameProblem,
  PortConflictTarget,
  ProxyProblem,
  ValidationError,
} from "../bindings";
import i18n from "../i18n";
import { isWindowsPlatform } from "./processRule";

export interface FieldErrors {
  name?: string;
  port?: string;
  form: string[];
}

function formatPortConflictTarget(withTarget: PortConflictTarget): string {
  return withTarget === "Controller" ? i18n.t("validation:controllerPort") : withTarget.Listener;
}

function formatNameProblem(reason: NameProblem): string {
  return i18n.t(`validation:nameProblem.${reason}`);
}

function formatProxyProblem(reason: ProxyProblem): string {
  if (typeof reason === "object") {
    if ("InvalidRoutingValue" in reason) return i18n.t("validation:proxyProblem.InvalidRoutingValue", { value: reason.InvalidRoutingValue.value });
    return i18n.t("validation:proxyProblem.InvalidDomainOrCidr", { value: reason.InvalidDomainOrCidr.value });
  }
  return i18n.t(`validation:proxyProblem.${reason}`);
}

export function formatExePathProblem(reason: ExePathProblem): string {
  if (typeof reason === "object") {
    return i18n.t("validation:exePathProblem.GuardFileNameMismatch", {
      expected: reason.GuardFileNameMismatch.expected,
    });
  }
  if (!isWindowsPlatform()) {
    if (reason === "ProcessNameContainsPath") {
      return i18n.t("validation:exePathProblem.ProcessNameContainsPathUnix");
    }
    if (reason === "NotAbsoluteLocalPath") {
      return i18n.t("common:processRule.notUnixFullPath");
    }
  }
  return i18n.t(`validation:exePathProblem.${reason}`);
}

function formatIntervalField(field: IntervalField): string {
  if (typeof field === "object") {
    if ("RuleProviderSecs" in field) return i18n.t("validation:intervalField.RuleProviderSecs", { name: field.RuleProviderSecs.name });
    return i18n.t("validation:intervalField.SubscriptionUpdateIntervalMins", {
      subscription: field.SubscriptionUpdateIntervalMins.subscription,
    });
  }
  return i18n.t(`validation:intervalField.${field}`);
}

function formatDanglingTarget(target: DanglingTarget): string {
  if (typeof target === "object") {
    if ("ChainHop" in target) return i18n.t("validation:danglingTarget.ChainHop", target.ChainHop);
    if ("RuleProvider" in target) return i18n.t("validation:danglingTarget.RuleProvider", { owner: target.RuleProvider.owner, name: target.RuleProvider.name });
    if ("ManualNodeGroup" in target) {
      return i18n.t("validation:danglingTarget.ManualNodeGroup", { node: target.ManualNodeGroup.node });
    }
    if ("ListenerExit" in target) {
      return i18n.t("validation:danglingTarget.ListenerExit", { listener: target.ListenerExit.listener });
    }
    if ("SubscriptionFallbackListener" in target) {
      return i18n.t("validation:danglingTarget.SubscriptionFallbackListener", {
        subscription: target.SubscriptionFallbackListener.subscription,
      });
    }
    return i18n.t("validation:danglingTarget.SubscriptionFallbackExit", {
      subscription: target.SubscriptionFallbackExit.subscription,
    });
  }
  return i18n.t(`validation:danglingTarget.${target}`);
}

/** Maps backend validation errors onto form fields; anything unplaceable goes to `form`. */
export function fieldErrors(errors: ValidationError[]): FieldErrors {
  const out: FieldErrors = { form: [] };
  for (const e of errors) {
    if ("PortConflict" in e) {
      out.port ??= i18n.t("validation:portConflict", {
        port: e.PortConflict.port,
        target: formatPortConflictTarget(e.PortConflict.with),
      });
    } else if ("DuplicateName" in e) {
      out.name ??= i18n.t("validation:duplicateName", { name: e.DuplicateName.name });
    } else if ("InvalidName" in e) {
      out.name ??= formatNameProblem(e.InvalidName.reason);
    } else if ("DanglingRef" in e) {
      out.form.push(i18n.t("validation:danglingRef", { target: formatDanglingTarget(e.DanglingRef.target) }));
    } else if ("TunUnavailable" in e) {
      if (e.TunUnavailable.conflicts.length > 0) {
        out.form.push(
          i18n.t("common:backendErrors.TunRouteConflict", {
            adapters: e.TunUnavailable.conflicts.join(i18n.t("common:exitDialog.listSep")),
          }),
        );
      } else {
        out.form.push(
          i18n.t("common:backendErrors.TunRouteCheckFailed", {
            detail: e.TunUnavailable.detail ?? "",
          }),
        );
      }
    } else if ("CoreRejected" in e) {
      out.form.push(i18n.t("validation:coreRejected", { message: e.CoreRejected.message }));
    } else if ("RuleInterfaceMismatch" in e) {
      out.form.push(
        i18n.t("validation:ruleInterfaceMismatch", {
          rule: e.RuleInterfaceMismatch.rule,
          node: e.RuleInterfaceMismatch.node,
        }),
      );
    } else if ("InterfaceMismatch" in e) {
      out.form.push(
        i18n.t("validation:interfaceMismatch", {
          exit: e.InterfaceMismatch.exit,
          node: e.InterfaceMismatch.node,
        }),
      );
    } else if ("InvalidProxy" in e) {
      out.form.push(
        i18n.t("validation:invalidProxy", {
          name: e.InvalidProxy.name,
          reason: formatProxyProblem(e.InvalidProxy.reason),
        }),
      );
    } else if ("DuplicateProcessRule" in e) {
      out.form.push(i18n.t("validation:duplicateProcessRule", { exePath: e.DuplicateProcessRule.exe_path }));
    } else if ("InvalidExePath" in e) {
      out.form.push(
        i18n.t("validation:invalidExePath", {
          exePath: e.InvalidExePath.exe_path,
          reason: formatExePathProblem(e.InvalidExePath.reason),
        }),
      );
    } else if ("EmptyProcessRule" in e) {
      out.form.push(i18n.t("validation:emptyProcessRule"));
    } else if ("AppProcess" in e) {
      out.form.push(
        i18n.t("validation:appProcess", { exePath: e.AppProcess.exe_path, app: e.AppProcess.app }),
      );
    } else {
      out.form.push(
        i18n.t("validation:intervalOutOfRange", {
          field: formatIntervalField(e.IntervalOutOfRange.field),
          value: e.IntervalOutOfRange.value,
        }),
      );
    }
  }
  return out;
}
