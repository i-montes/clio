import { CircleAlert, LoaderCircle } from "lucide-react";
import { lazy, Suspense, useEffect, useState } from "react";
import { Navigate, Route, Routes } from "react-router";
import { SWRConfig } from "swr";

import { api, ApiError, offline, reads, useClioState } from "./api/client";
import { OkSchema } from "./api/schemas";
import { Boundary } from "./components/boundary";
import { Closed } from "./components/closed";
import { Layout } from "./components/layout";
import { Notices, PushAsk } from "./components/notices";
import { Frame, Page } from "./components/shell";
import { useApplyTheme } from "./components/theme";
import { Alert, AlertDescription, AlertTitle } from "./components/ui/alert";
import { Toaster } from "./components/ui/toast";
import { useT } from "./i18n";
import { Approvals } from "./pages/approvals";
import { Chat } from "./pages/chat";
import { Create } from "./pages/create";
import { KeysPage } from "./pages/keys";
import { Login } from "./pages/login";
import { AwayPage } from "./pages/parts/away";
import { McpPage } from "./pages/parts/mcp";
import { PartsRoundPage } from "./pages/parts/round";
import { ServicesPage } from "./pages/parts/services";
import { SkillsPage } from "./pages/parts/skills";
import { WakesPage } from "./pages/parts/wakes";
import { Settings } from "./pages/settings";
import { ActivityPage } from "./pages/state/activity";
import { DoctorPage } from "./pages/state/doctor";
import { PermissionsPage } from "./pages/state/permissions";
import { RoundPage } from "./pages/state/round";
import { UsagePage } from "./pages/state/usage";
import { Status } from "./pages/status";
import { useUi } from "./store/ui";

// The memory's map brings WebGL and its layout: loaded only when it is opened.
const Memory = lazy(() => import("./pages/memory").then((m) => ({ default: m.Memory })));

/** Everything but the login: the page while there is a server and a session. */
function Shell() {
  const t = useT();
  const { data, error, mutate } = useClioState();
  const [stopped, setStopped] = useState(false);
  const setLang = useUi((s) => s.setLang);
  useEffect(() => {
    if (data) setLang(data.language);
  }, [data, setLang]);
  if (stopped) return <Closed why="stopped" />;
  const session = !(error instanceof ApiError && error.status === 401);
  const cut = offline(error);
  // Through a cut the page stays, with what is being written in it.
  if (!session || (cut && !data)) return <Closed why={session ? "offline" : "session"} onRetry={() => void mutate()} />;
  const stop = () => {
    api("/api/shutdown", OkSchema, { method: "POST" })
      .catch(() => undefined)
      .finally(() => setStopped(true));
  };
  return (
    <>
    <Toaster closeLabel={t.settings.close}>
      <PushAsk />
    </Toaster>
    <Notices />
    <div role="status" className="pointer-events-none fixed inset-x-0 top-[66px] z-40 flex justify-center md:top-2">
      {cut && (
        <span className="glass flex items-center gap-2 rounded-full px-3 py-1.5 text-xs text-ink2">
          <LoaderCircle className="size-3.5 animate-spin" aria-hidden="true" />
          {t.closed.again}
        </span>
      )}
    </div>
    <Routes>
      <Route element={<Frame onStop={stop} />}>
        <Route index element={<Chat />} />
        <Route
          path="approvals"
          element={
            <Page>
              <Approvals />
            </Page>
          }
        />
        <Route
          path="create"
          element={
            <Page>
              <Create />
            </Page>
          }
        />
        <Route
          path="memory"
          element={
            <div className="h-full pt-[60px] pb-[84px] md:pb-0">
              <Boundary>
                <Suspense fallback={null}>
                  <Memory />
                </Suspense>
              </Boundary>
            </div>
          }
        />
      </Route>
      <Route element={<Layout />}>
        <Route
          path="state"
          element={
            error && !cut ? (
              <Alert variant="destructive">
                <CircleAlert />
                <AlertTitle>{t.error.title}</AlertTitle>
                <AlertDescription className="break-all">
                  {t.error.body} {error instanceof Error ? error.message : String(error)}
                </AlertDescription>
              </Alert>
            ) : (
              <Status />
            )
          }
        />
        <Route path="settings" element={<Settings />} />
        <Route path="settings/:section" element={<Settings />} />
        <Route path="parts" element={<McpPage />} />
        <Route path="parts/skills" element={<SkillsPage />} />
        <Route path="parts/services" element={<ServicesPage />} />
        <Route path="parts/wakes" element={<WakesPage />} />
        <Route path="parts/round" element={<PartsRoundPage />} />
        <Route path="parts/away" element={<AwayPage />} />
        <Route path="state/doctor" element={<DoctorPage />} />
        <Route path="state/activity" element={<ActivityPage />} />
        <Route path="state/round" element={<RoundPage />} />
        <Route path="state/permissions" element={<PermissionsPage />} />
        <Route path="state/usage" element={<UsagePage />} />
        <Route path="keys" element={<KeysPage />} />
      </Route>
      <Route path="*" element={<Navigate to="/" replace />} />
    </Routes>
    </>
  );
}

export function App() {
  useApplyTheme();
  return (
    <SWRConfig value={reads}>
      <Routes>
        <Route path="/login" element={<Login />} />
        <Route path="/*" element={<Shell />} />
      </Routes>
    </SWRConfig>
  );
}
