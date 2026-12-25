import { ConfigProvider } from "@douyinfe/semi-ui-19";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { HashRouter, Navigate, Route, Routes } from "react-router-dom";
import { useDesktopState } from "./api/desktop";
import { useRuntimeEvents } from "./api/events";
import { ApplyResultProvider } from "./components/ApplyResultSnackbar";
import { AppShell } from "./components/AppShell";
import { ExitConfirmDialog } from "./components/ExitConfirmDialog";
import { getSemiLocale, isRtlLocale, syncResolvedLanguage } from "./i18n";
import { setDetectedGuardSupport, setDetectedPlatform } from "./lib/processRule";
import { SharedRoutingPage } from "./pages/SharedRouting";
import { AppsPage } from "./pages/AppsPage";
import { ConnectionsPage } from "./pages/ConnectionsPage";
import { DiagnosticsPage } from "./pages/DiagnosticsPage";
import { ListenersPage } from "./pages/ListenersPage";
import { LogsPage } from "./pages/LogsPage";
import { NodesPage } from "./pages/NodesPage";
import { OverviewPage } from "./pages/OverviewPage";
import { ProcessRoutingPage } from "./pages/ProcessRoutingPage";
import { SettingsPage } from "./pages/SettingsPage";
import { SubscriptionsPage } from "./pages/SubscriptionsPage";

function Events() {
  useRuntimeEvents();
  const { data: desktop } = useDesktopState();
  useEffect(() => {
    if (desktop?.platform) {
      setDetectedPlatform(desktop.platform);
    }
    if (typeof desktop?.capabilities?.guard === "boolean") {
      setDetectedGuardSupport(desktop.capabilities.guard);
    }
    if (desktop?.resolved_language) {
      void syncResolvedLanguage(desktop.resolved_language);
    }
  }, [desktop?.platform, desktop?.capabilities?.guard, desktop?.resolved_language]);
  return null;
}

function ApplicationShell() {
  return (
    <AppShell>
      <ExitConfirmDialog />
      <Routes>
        <Route path="/" element={<OverviewPage />} />
        <Route path="/shared-routing" element={<SharedRoutingPage />} />
        <Route path="/listeners" element={<ListenersPage />} />
        <Route path="/apps" element={<AppsPage />} />
        <Route path="/process-routing" element={<ProcessRoutingPage />} />
        <Route path="/subscriptions" element={<SubscriptionsPage />} />
        <Route path="/nodes" element={<NodesPage />} />
        <Route path="/connections" element={<ConnectionsPage />} />
        <Route path="/logs" element={<LogsPage />} />
        <Route path="/settings" element={<SettingsPage />} />
        <Route path="/diagnostics" element={<DiagnosticsPage />} />
        <Route path="*" element={<Navigate to="/" replace />} />
      </Routes>
    </AppShell>
  );
}

export default function App() {
  // Keep the client with its query observers when Fast Refresh re-evaluates this module.
  const [queryClient] = useState(() => new QueryClient());
  const { i18n } = useTranslation();
  const semiLocale = getSemiLocale(i18n.language);
  const direction = isRtlLocale(i18n.language) ? "rtl" : "ltr";

  return (
    <ConfigProvider locale={semiLocale} direction={direction}>
      <QueryClientProvider client={queryClient}>
        <ApplyResultProvider>
          <Events />
          <HashRouter>
            <ApplicationShell />
          </HashRouter>
        </ApplyResultProvider>
      </QueryClientProvider>
    </ConfigProvider>
  );
}
