import type { ApplyOutcome, DelayError, DelayResult, ExitStatus, ListenerId, ListenerStatus, RuntimeStatus } from "../bindings";
import i18n from "../i18n";

export type LabelColor = "success" | "default" | "warning" | "error";
export interface Label {
  text: string;
  color: LabelColor;
}

const UNITS = ["B", "KB", "MB", "GB", "TB", "PB"];

export function formatBytes(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "0 B";
  let i = 0;
  let v = n;
  while (v >= 1024 && i < UNITS.length - 1) {
    v /= 1024;
    i++;
  }
  if (i === 0) return `${Math.round(v)} B`;
  return `${parseFloat(v.toFixed(1))} ${UNITS[i]}`;
}

export function formatRate(n: number): string {
  return `${formatBytes(n)}/s`;
}

export function formatDuration(ms: number | null): string {
  if (ms === null) return "—";
  const s = Math.floor(ms / 1000);
  if (s < 60) return i18n.t("common:duration.sec", { s });
  const m = Math.floor(s / 60);
  if (m < 60) return i18n.t("common:duration.minSec", { m, s: s % 60 });
  return i18n.t("common:duration.hourMin", { h: Math.floor(m / 60), m: m % 60 });
}

export function exitStatusLabel(s: ExitStatus): Label {
  switch (s) {
    case "Ok":
      return { text: i18n.t("common:exitStatus.Ok"), color: "success" };
    case "NodeMissing":
      return { text: i18n.t("common:exitStatus.NodeMissing"), color: "error" };
    case "AllMembersMissing":
      return { text: i18n.t("common:exitStatus.AllMembersMissing"), color: "error" };
    case "InterfaceUnavailable":
      return { text: i18n.t("common:exitStatus.InterfaceUnavailable"), color: "error" };
  }
}

/**
 * True when listener `id` as saved is not what mihomo runs: core not running,
 * the last apply closed everything, or mihomo's current config lacks it (e.g.
 * a retry from the fail-closed empty config was rejected again).
 */
export function listenerNotEffective(status: RuntimeStatus, id: ListenerId): boolean {
  if (status.core !== "Running") return true;
  const a = status.last_apply;
  if (a !== null && ("FailedClosed" in a || "FailedCoreStopped" in a)) return true;
  return !status.effective_listeners.includes(id);
}

export function listenerStatusLabel(s: ListenerStatus, isPortFailed: boolean, notEffective = false): Label {
  if (notEffective && s === "Active") return { text: i18n.t("common:listenerStatus.notEffective"), color: "warning" };
  if (isPortFailed) return { text: i18n.t("common:listenerStatus.portFailed"), color: "error" };
  if (s === "Active") return { text: i18n.t("common:listenerStatus.active"), color: "success" };
  if (s === "DisabledByUser") return { text: i18n.t("common:listenerStatus.disabled"), color: "default" };
  if (s === "NoExit") return { text: i18n.t("common:listenerStatus.noExit"), color: "warning" };
  switch (s.ExitBroken.exit_status) {
    case "NodeMissing":
      return { text: i18n.t("common:listenerStatus.nodeMissing"), color: "error" };
    case "AllMembersMissing":
      return { text: i18n.t("common:exitStatus.AllMembersMissing"), color: "error" };
    case "InterfaceUnavailable":
      return { text: i18n.t("common:exitStatus.InterfaceUnavailable"), color: "error" };
    case "Ok":
      // Should not happen: a broken listener always has a non-Ok exit.
      return { text: i18n.t("common:exitStatus.broken"), color: "error" };
  }
}

/** User-facing lines for an apply outcome; empty means nothing to report. */
export function applyOutcomeMessages(o: ApplyOutcome): string[] {
  const uncutLine = i18n.t("common:applyOutcome.uncut");
  if ("Reloaded" in o) {
    const lines = o.Reloaded.failed_listeners.map((f) =>
      i18n.t("common:applyOutcome.portBusy", { name: f.name }),
    );
    if (o.Reloaded.uncut > 0) lines.push(uncutLine);
    return lines;
  }
  if ("StopUnconfirmed" in o) return [i18n.t("common:applyOutcome.stopUnconfirmed")];
  if ("FailedKeptPrevious" in o) {
    return [i18n.t("common:applyOutcome.keptPrevious")];
  }
  if ("FailedClosed" in o) {
    const lines = [i18n.t("common:applyOutcome.failedClosed")];
    if (o.FailedClosed.uncut > 0) lines.push(uncutLine);
    return lines;
  }
  if ("NotRunning" in o) {
    return [
      o.NotRunning.start_error === null
        ? i18n.t("common:applyOutcome.savedOffline")
        : i18n.t("common:applyOutcome.startFailed"),
    ];
  }
  return [i18n.t("common:applyOutcome.coreStopped")];
}

export type DelayTone = "green" | "blue" | "amber" | "red";

/**
 * Shared by node cards, candidate pickers and current-proxy results.
 * Aligned with Clash Verge Rev `DelayManager.formatDelayColor`:
 * - 1..249 ms: green / success
 * - 250..399 ms: blue / primary
 * - >= 400 ms: amber / warning
 * - null or <= 0 (timeout / error): red / error
 */
export function delayColor(ms: number | null): "success" | "primary" | "warning" | "error" {
  if (ms === null || ms <= 0) return "error";
  if (ms >= 400) return "warning";
  if (ms >= 250) return "primary";
  return "success";
}

export function delayTone(ms: number | null): DelayTone {
  if (ms === null || ms <= 0) return "red";
  if (ms >= 400) return "amber";
  if (ms >= 250) return "blue";
  return "green";
}

export function delayToneColor(tone: DelayTone | "muted"): string {
  switch (tone) {
    case "green":
      return "var(--semi-color-success)";
    case "blue":
      return "var(--semi-color-primary)";
    case "amber":
      return "var(--semi-color-warning)";
    case "red":
      return "var(--semi-color-danger)";
    case "muted":
      return "var(--semi-color-text-2)";
  }
}

export function delayToneBgColor(tone: DelayTone | "muted"): string {
  switch (tone) {
    case "green":
      return "var(--semi-color-success-light-default)";
    case "blue":
      return "var(--semi-color-primary-light-default)";
    case "amber":
      return "var(--semi-color-warning-light-default)";
    case "red":
      return "var(--semi-color-danger-light-default)";
    case "muted":
      return "var(--semi-color-fill-0)";
  }
}

/** Short label and explanation for a delay test that produced no number. */
export function delayFailure(error: DelayError | null | undefined): { text: string; detail: string } {
  if (error == null || error === "Timeout") {
    return { text: i18n.t("common:delayFailure.timeoutText"), detail: i18n.t("common:delayFailure.timeoutDetail") };
  }
  if (error === "Failed") {
    return { text: i18n.t("common:delayFailure.failedText"), detail: i18n.t("common:delayFailure.failedDetail") };
  }
  if (error === "NotFound") {
    return { text: i18n.t("common:delayFailure.notFoundText"), detail: i18n.t("common:delayFailure.notFoundDetail") };
  }
  if (error === "NoCore") {
    return { text: i18n.t("common:delayFailure.noCoreText"), detail: i18n.t("common:delayFailure.noCoreDetail") };
  }
  if ("CoreUnreachable" in error) {
    return {
      text: i18n.t("common:delayFailure.unreachableText"),
      detail: i18n.t("common:delayFailure.unreachableDetail", { error: error.CoreUnreachable }),
    };
  }
  return { text: i18n.t("common:delayFailure.otherText"), detail: error.Other };
}

/** `123 ms`, or the failure label. */
export function delayText(d: DelayResult): string {
  return d.ms === null ? delayFailure(d.error).text : `${d.ms} ms`;
}
