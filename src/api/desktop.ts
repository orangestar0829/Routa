import { invoke } from "@tauri-apps/api/core";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type {
  NodeRef,
  DesktopState,
  Language,
  ResolvedLanguage,
  UiPreferences,
  CaptureMode,
  ProxyMode,
  ConnectionInfo,
  CoreLogSnapshot,
} from "../bindings";
export type {
  DesktopState,
  Language,
  ResolvedLanguage,
  UiPreferences,
  CaptureMode,
} from "../bindings";

export const desktopApi = {
  state: () => invoke<DesktopState>("desktop_state"),
  preferences: (input: UiPreferences) =>
    invoke<UiPreferences>("save_ui_preferences", { input }),
  setLanguage: (lang: Language) =>
    invoke<ResolvedLanguage>("set_language", { lang }),
  connect: (mode: CaptureMode | null) =>
    invoke<DesktopState>("set_desktop_connection", { mode }),
  setProxyPort: (port: number) =>
    invoke<DesktopState>("set_system_proxy_port", { port }),
  setProxyLan: (allow: boolean) =>
    invoke<DesktopState>("set_system_proxy_lan", { allow }),
  setProxyMode: (mode: ProxyMode) =>
    invoke<DesktopState>("set_system_proxy_mode", { mode }),
  selectNode: (node: NodeRef) =>
    invoke<DesktopState>("select_system_node", { node }),
  changeNode: (id: string, node: NodeRef) =>
    invoke<void>("change_process_node", { id, node }),
  setRuleEnabled: (id: string, enabled: boolean) =>
    invoke<void>("set_process_rule_enabled", { id, enabled }),
  connections: () => invoke<ConnectionInfo[]>("get_connection_details"),
  closeConnection: (id: string) => invoke<void>("close_connection", { id }),
  closeAllConnections: () => invoke<void>("close_all_connections"),
  logs: () => invoke<CoreLogSnapshot>("read_core_log"),
};
export function useDesktopState() {
  return useQuery({
    queryKey: ["desktop"],
    queryFn: desktopApi.state,
    refetchInterval: 2000,
  });
}
export function useDesktopMutation<A, T>(run: (arg: A) => Promise<T>) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: run,
    onSettled: async () => {
      await Promise.all(
        ["desktop", "model", "status", "procroute"].map((key) =>
          qc.invalidateQueries({ queryKey: [key] }),
        ),
      );
    },
  });
}
