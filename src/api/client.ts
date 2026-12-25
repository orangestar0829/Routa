import { invoke } from "@tauri-apps/api/core";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useRef, useSyncExternalStore } from "react";
import {
  commands,
  type ApplyOutcome,
  type DelayResult,
  type ExePathProblem,
  type Exit,
  type Listener,
  type Result,
  type ValidationError,
} from "../bindings";
import { useApplyResult } from "../components/ApplyResultSnackbar";
import i18n from "../i18n";
import { detectDesktopPlatform } from "../lib/processRule";
import { fieldErrors, formatExePathProblem } from "../lib/validation";
import { getTraffic, getTrafficHistory, subscribeTraffic, type TrafficHistory } from "./trafficStore";

export interface ApiValidationError {
  kind: "validation";
  errors: ValidationError[];
}

export interface BackendErrorLike {
  code: string;
  params?: Partial<Record<string, string>>;
  detail?: string | null;
  validation?: ValidationError[];
  exe_problem?: ExePathProblem | null;
  causes?: BackendErrorLike[];
}

export class ApiBackendError extends Error {
  readonly backend: BackendErrorLike;

  constructor(backend: BackendErrorLike) {
    super(formatBackendError(backend));
    this.name = "ApiBackendError";
    this.backend = backend;
  }
}

export function isValidationError(e: unknown): e is ApiValidationError {
  return typeof e === "object" && e !== null && (e as ApiValidationError).kind === "validation";
}

export function isBackendError(e: unknown): e is BackendErrorLike {
  return (
    typeof e === "object" &&
    e !== null &&
    typeof (e as BackendErrorLike).code === "string" &&
    !isValidationError(e)
  );
}

export function formatBackendError(err: BackendErrorLike): string {
  if (err.code === "MultipleErrors" && Array.isArray(err.causes) && err.causes.length > 0) {
    return err.causes.map(formatBackendError).join("; ");
  }
  if (err.code === "ValidationFailed" && Array.isArray(err.validation) && err.validation.length > 0) {
    return validationText(err.validation);
  }
  if (err.code === "AppInvalidProcess" && err.exe_problem) {
    return i18n.t("common:backendErrors.AppInvalidProcess", {
      process: err.params?.process ?? "",
      reason: formatExePathProblem(err.exe_problem),
    });
  }
  const nestedDetail =
    Array.isArray(err.causes) && err.causes.length > 0
      ? err.causes.map(formatBackendError).join("; ")
      : (err.detail ?? "");
  const causeParams =
    Array.isArray(err.causes) && err.causes.length > 0
      ? Object.fromEntries(err.causes.map((c, idx) => [`cause${idx}`, formatBackendError(c)]))
      : {};
  if (err.code === "OperationFailed") {
    return nestedDetail.trim() ? nestedDetail : i18n.t("common:errors.operationFailed");
  }
  const key = `common:backendErrors.${err.code}`;
  if (i18n.exists(key)) {
    const rawBundle = i18n.getResourceBundle(i18n.language, "common") as
      | { backendErrors?: Record<string, string> }
      | undefined;
    const template = rawBundle?.backendErrors?.[err.code] ?? "";
    const tDynamic = i18n.t as unknown as (
      k: string,
      opts?: Record<string, unknown>,
    ) => string;
    const defaultParams =
      err.code === "TunWaitingAdapter"
        ? { adapter: detectDesktopPlatform() === "macos" ? "utun1989" : "RoutaTun" }
        : {};
    const text = tDynamic(key, {
      ...defaultParams,
      ...causeParams,
      ...(err.params ?? {}),
      detail: nestedDetail,
    });
    if (
      nestedDetail.trim() &&
      !template.includes("{{detail}}") &&
      !template.includes("{{cause0}}")
    ) {
      return `${text}: ${nestedDetail}`;
    }
    return text;
  }
  return nestedDetail.trim() ? nestedDetail : i18n.t("common:errors.operationFailed");
}

export function formatBackendText(value: BackendErrorLike | string | null | undefined): string {
  if (!value) return "";
  if (typeof value === "string") return value;
  return isBackendError(value) ? formatBackendError(value) : String(value);
}

type UnwrappableError = ValidationError[] | BackendErrorLike | string | null;

/** Unwraps a bindings Result: validation failures throw `ApiValidationError`, structured errors throw `ApiBackendError`. */
export function unwrap<T>(r: Result<T, UnwrappableError>): T {
  if (r.status === "ok") return r.data;
  if (Array.isArray(r.error)) {
    throw { kind: "validation", errors: r.error } satisfies ApiValidationError;
  }
  if (isBackendError(r.error)) {
    if (
      r.error.code === "ValidationFailed" &&
      Array.isArray(r.error.validation) &&
      r.error.validation.length > 0
    ) {
      throw { kind: "validation", errors: r.error.validation } satisfies ApiValidationError;
    }
    throw new ApiBackendError(r.error);
  }
  throw new Error(typeof r.error === "string" ? r.error : i18n.t("common:errors.operationFailed"));
}

export function useModel() {
  return useQuery({ queryKey: ["model"], queryFn: () => commands.getModel() });
}

export function useStatus() {
  return useQuery({ queryKey: ["status"], queryFn: () => commands.getStatus() });
}

export function useTraffic() {
  return useSyncExternalStore(subscribeTraffic, getTraffic);
}

export function useTrafficHistory(): TrafficHistory {
  return useSyncExternalStore(subscribeTraffic, getTrafficHistory);
}

interface MutationOptions {
  errorFeedback?: "global" | "local";
  applyFeedback?: boolean;
}

function useApiMutation<A extends unknown[], T>(
  run: (...a: A) => Promise<Result<T, UnwrappableError>>,
  options: MutationOptions = {},
) {
  const qc = useQueryClient();
  const apply = useApplyResult();
  return useMutation({
    mutationFn: async (a: A) => unwrap(await run(...a)),
    onError: (e) => {
      // Async callers own validation errors; local mode also owns ordinary failures.
      if (!isValidationError(e) && options.errorFeedback !== "local") apply.showError(errorMessage(e));
    },
    onSuccess: (data) => {
      if (options.applyFeedback !== false && typeof data === "object" && data !== null && isApplyOutcome(data)) apply.show(data);
      void qc.invalidateQueries({ queryKey: ["model"] });
      void qc.invalidateQueries({ queryKey: ["status"] });
      void qc.invalidateQueries({ queryKey: ["procroute"] });
    },
  });
}

export function errorMessage(e: unknown): string {
  if (isValidationError(e)) return validationText(e.errors);
  if (e instanceof ApiBackendError) return formatBackendError(e.backend);
  if (isBackendError(e)) return formatBackendError(e);
  if (e instanceof Error) return e.message;
  const t = String(e ?? "");
  return t === "" ? i18n.t("common:errors.operationFailed") : t;
}

export function validationText(errors: ValidationError[]): string {
  const f = fieldErrors(errors);
  return [...(f.name ? [f.name] : []), ...(f.port ? [f.port] : []), ...f.form].join("\n");
}

function isApplyOutcome(d: object): d is ApplyOutcome {
  return "Reloaded" in d || "StopUnconfirmed" in d || "FailedKeptPrevious" in d || "FailedClosed" in d || "FailedCoreStopped" in d || "NotRunning" in d;
}

type Fn<A extends unknown[], T> = (...a: A) => Promise<Result<T, UnwrappableError>>;

// Each hook's mutate takes a single argument (or an args tuple for multi-arg commands).
export function make<A extends unknown[], T>(get: () => Fn<A, T>) {
  return (options: MutationOptions = {}) => {
    const m = useApiMutation<A, T>((...a) => get()(...a), options);
    const apply = useApplyResult();
    return {
      ...m,
      // Fire-and-forget callers have no form to put validation errors in: show them as a fallback.
      // mutateAsync callers handle validation errors themselves.
      mutate: (...a: A) =>
        m.mutate(a, {
          onError: (e) => {
            if (isValidationError(e)) apply.showError(validationText(e.errors));
          },
        }),
      mutateAsync: (...a: A) => m.mutateAsync(a),
    };
  };
}

export const useSaveManualNode = make(() => commands.saveManualNode);
export const useDeleteManualNode = make(() => commands.deleteManualNode);
export const useSaveNodeGroup = make(() => commands.saveNodeGroup);
export const useDeleteNodeGroup = make(() => commands.deleteNodeGroup);
export const useParseProxyYaml = make(() => commands.parseProxyYaml);

/** Currently selected member of each given select-type proxy group (mihomo names). */
export function useGroupNow(names: string[]) {
  return useQuery({
    queryKey: ["groupNow", ...names],
    queryFn: async () => unwrap(await commands.groupNow(names)),
    refetchInterval: 5000,
  });
}

export const useSaveListener = make(() => commands.saveListener);
export const useSaveSharedRouting = make(() => commands.saveSharedRouting);
export const useDeleteListener = make(() => commands.deleteListener);
export const useSaveExit = make(() => commands.saveExit);
export const useDeleteExit = make(() => commands.deleteExit);
export const useSaveSubscription = make(() => commands.saveSubscription);
export const useDeleteSubscription = make(() => commands.deleteSubscription);
export const useRefreshSubscription = make(() => commands.refreshSubscription);
export const useSelectGroupMember = make(() => commands.selectGroupMember);
export const useSaveSettings = make(() => commands.saveSettings);
const useTestDelaysCommand = make(() => commands.testDelays);

/**
 * Delay tests. Results land in `status.delays` one by one while a batch runs,
 * so `waiting(name, result)` is true only until this run's result for `name` arrives.
 */
export function useTestDelays(options: MutationOptions = {}) {
  const test = useTestDelaysCommand(options);
  const startedAt = useRef(0);
  const mark = () => { startedAt.current = Math.floor(Date.now() / 1000); };
  return {
    ...test,
    mutate: (names: string[]) => { mark(); test.mutate(names); },
    mutateAsync: (names: string[]) => { mark(); return test.mutateAsync(names); },
    waiting: (name: string | null | undefined, result?: DelayResult) =>
      test.isPending && !!name && !!test.variables?.[0]?.includes(name)
      && !(result && !result.stale && result.tested_at >= startedAt.current),
  };
}
export const useRetryTailscaleExitNodes = make(() => commands.retryTailscaleExitNodes);
export const useOpenLogDir = make(() => commands.openLogDir);
export const useResetTraffic = make(() => commands.resetTraffic);

export function useCoreControl() {
  const start = make(() => commands.coreStart)();
  const stop = make(() => commands.coreStop)();
  const restart = make(() => commands.coreRestart)();
  return {
    start,
    stop,
    restart,
    isPending: start.isPending || stop.isPending || restart.isPending,
  };
}

export const useSaveProxy = make(() => async (l: Listener, target: Exit): Promise<Result<ApplyOutcome, ValidationError[]>> => {
  try { return { status: "ok", data: await invoke("save_proxy", { l, target }) }; }
  catch (e) { if (Array.isArray(e)) return { status: "error", error: e }; throw e; }
});
