import { LoaderCircle } from "lucide-react";
import { lazy, Suspense, useEffect, useState } from "react";
import { Navigate, Outlet, Route, Routes } from "react-router";
import { SWRConfig } from "swr";

import { api, ApiError, offline, reads, useClioState } from "./api/client";
import { OkSchema } from "./api/schemas";
import { Boundary } from "./components/boundary";
import { Closed } from "./components/closed";
import { Notices, PushAsk } from "./components/notices";
import { Frame, Page } from "./components/shell";
import { useApplyTheme } from "./components/theme";
import { Toaster } from "./components/ui/toast";
import { useT } from "./i18n";
import { Approvals } from "./pages/approvals";
import { ArtifactPage } from "./pages/artifacts/doc";
import { Artifacts } from "./pages/artifacts/list";
import { Chat } from "./pages/chat";
import { General } from "./pages/general";
import { KeysPage } from "./pages/keys";
import { Login } from "./pages/login";
import { AutoPage } from "./pages/parts/auto";
import { McpPage, SignInBack } from "./pages/parts/mcp";
import { SkillsPage } from "./pages/parts/skills";
import { ConfigSection, Settings } from "./pages/settings";
import { ActivityPage } from "./pages/state/activity";
import { DoctorPage } from "./pages/state/doctor";
import { PermissionsPage } from "./pages/state/permissions";
import { Failed } from "./pages/state/tabs";
import { UsagePage } from "./pages/state/usage";
import { Status } from "./pages/status";
import { TaskPage } from "./pages/task";
import { Welcome } from "./pages/welcome";
import { useUi } from "./store/ui";

// The memory's map brings WebGL and its layout: loaded only when it is opened.
const Memory = lazy(() => import("./pages/memory").then((m) => ({ default: m.Memory })));

/** The addresses of before, and where each one's page is now. */
const moved = {
  create: "/artifacts",
  keys: "/settings/keys",
  state: "/settings/state",
  "state/doctor": "/settings/state/doctor",
  "state/activity": "/settings/state/activity",
  "state/permissions": "/settings/permissions",
  "state/usage": "/usage",
  "state/round": "/parts/auto#round",
  "parts/away": "/parts/auto#away",
  "parts/round": "/parts/auto#round",
  "parts/wakes": "/parts/auto#wakes",
  "parts/services": "/parts/auto#services",
};

/** Everything but the login: the page while there is a server and a session. */
function Shell() {
  const t = useT();
  const { data, error, mutate } = useClioState();
  const [stopped, setStopped] = useState(false);
  const setLang = useUi((s) => s.setLang);
  // A new Clio's setup, told as the page opens and on until she answers: a key that was kept and
  // gave no answer is not its end.
  const [setup, setSetup] = useState<boolean | null>(null);
  if (data && setup === null) setSetup(!!data.setup);
  useEffect(() => {
    // In the setup the person picks it there.
    if (data && setup === false) setLang(data.language);
  }, [data, setup, setLang]);
  if (stopped) return <Closed why="stopped" />;
  const session = !(error instanceof ApiError && error.status === 401);
  const cut = offline(error);
  // Through a cut the page stays, with what is being written in it.
  if (!session || (cut && !data)) return <Closed why={session ? "offline" : "session"} onRetry={() => void mutate()} />;
  if (setup && data) return <Welcome state={data} onDone={() => setSetup(false)} />;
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
      <Route element={<Frame />}>
        <Route index element={<Chat />} />
        <Route
          path="approvals"
          element={
            <Page>
              <Approvals />
            </Page>
          }
        />
        <Route path="approvals/:id" element={<TaskPage />} />
        <Route
          path="artifacts"
          element={
            <Page>
              <Artifacts />
            </Page>
          }
        />
        <Route path="artifacts/:id" element={<ArtifactPage />} />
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
        <Route
          element={
            <Page wide>
              <Outlet />
            </Page>
          }
        >
          <Route path="parts" element={<McpPage />} />
          <Route path="parts/back/:name/:channel?" element={<SignInBack />} />
          <Route path="parts/skills" element={<SkillsPage />} />
          <Route path="parts/auto" element={<AutoPage />} />
          <Route path="usage" element={<UsagePage />} />
          <Route path="settings" element={<Settings />}>
            <Route index element={<General onStop={stop} />} />
            <Route path="permissions" element={<PermissionsPage />} />
            <Route path="keys" element={<KeysPage />} />
            <Route path="state" element={error && !cut ? <Failed error={error} /> : <Status />} />
            <Route path="state/doctor" element={<DoctorPage />} />
            <Route path="state/activity" element={<ActivityPage />} />
            <Route path=":section" element={<ConfigSection />} />
          </Route>
        </Route>
      </Route>
      {Object.entries(moved).map(([from, to]) => (
        <Route key={from} path={from} element={<Navigate to={to} replace />} />
      ))}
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
