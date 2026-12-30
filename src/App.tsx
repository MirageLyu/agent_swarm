import { useEffect } from "react";
import { commands } from "./ipc/commands";
import { Sidebar } from "./components/Sidebar";
import { Titlebar } from "./components/Titlebar";
import { CommandPalette } from "./components/CommandPalette";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { PlannerProgressOverlay } from "./components/global/PlannerProgressOverlay";
import { useUiStore } from "./stores/ui-store";
import type { Theme } from "./stores/ui-store";
import { useThreadStore } from "./stores/thread-store";
import { useTheme } from "./hooks/useTheme";
import { usePlannerEventSync } from "./hooks/usePlannerEventSync";
import { MissionComposer } from "./components/mission/MissionComposer";
import { ThreadView } from "./views/ThreadView";
import { MissionWorkspace } from "./views/MissionWorkspace";
import { MissionsView } from "./views/MissionsView";
import { PreflightView } from "./views/PreflightView";
import { WorkspaceView } from "./views/WorkspaceView";
import { ReportView } from "./views/ReportView";
import { ReviewView } from "./views/ReviewView";
import { InsightsView } from "./views/InsightsView";
import { SettingsView } from "./views/SettingsView";
import styles from "./App.module.css";

function ActiveView() {
  const view = useUiStore((s) => s.activeView);
  switch (view) {
    case "thread":
      return <ThreadView />;
    case "missions":
      // Phase 3: missions 入口统一进阶段式 MissionWorkspace（旧 MissionsView 仅作兜底）。
      return <MissionWorkspace />;
    case "preflight":
      return <PreflightView />;
    case "workspace":
      return <WorkspaceView />;
    case "review":
      return <ReviewView />;
    case "report":
      return <ReportView />;
    case "insights":
      return <InsightsView />;
    case "settings":
      return <SettingsView />;
    default:
      // 兜底：activeView 一旦出现非法值不至于回退到 undefined 让根组件返回空。
      return <MissionsView />;
  }
}

export default function App() {
  useTheme();
  // 全局订阅 planner 事件（必须在 App 根，不能在 view 内）。
  usePlannerEventSync();

  // Phase 2: 桌面壳启动即初始化 Project/Thread store（拉项目列表 + 订阅 thread-* 事件）。
  useEffect(() => {
    void useThreadStore.getState().init();
  }, []);

  // ⌘N / ⌘K 命令面板触发的新建 Thread 请求。
  const newThreadRequestNonce = useUiStore((s) => s.newThreadRequestNonce);
  useEffect(() => {
    if (newThreadRequestNonce === 0) return;
    void useThreadStore.getState().createThread().then((thread) => {
      if (thread) useUiStore.getState().setActiveView("thread");
    });
  }, [newThreadRequestNonce]);

  useEffect(() => {
    function handleKeyDown(e: KeyboardEvent) {
      if (!(e.metaKey || e.ctrlKey)) return;
      const store = useUiStore.getState();

      // FM-09 FR-07.3 快捷键。⌘K 开关面板，其余三个是"预置命令"的直达入口。
      // 全部只在 metaKey/ctrlKey 下触发，不会和输入框里的普通打字冲突。
      if (e.key === "k") {
        e.preventDefault();
        store.setCommandPaletteOpen(!store.commandPaletteOpen);
      } else if (e.key === "n") {
        e.preventDefault();
        store.requestNewThread();
      } else if (e.key === "b") {
        // Send Breadcrumb：开面板并让用户在里面选（面板内是两段式：选命令 → 输文本）。
        e.preventDefault();
        store.setCommandPaletteOpen(true);
      } else if (e.shiftKey && e.key.toLowerCase() === "t") {
        e.preventDefault();
        const order: Theme[] = ["system", "light", "dark"];
        store.setTheme(order[(order.indexOf(store.theme) + 1) % order.length]);
      }
    }
    document.addEventListener("keydown", handleKeyDown);
    return () => document.removeEventListener("keydown", handleKeyDown);
  }, []);

  // MVP onboarding：启动时探测 API key 是否已配置 + 同步 i18n 语言。
  // 一次 fetch 同时处理两件事，避免双重 IPC。
  // 失败（如 IPC 未就绪）静默忽略——下次进 Settings 时 useEffect 也会再 fetch。
  useEffect(() => {
    commands
      .getConfig()
      .then(async (c) => {
        useUiStore.getState().setApiKeyConfigured(c.has_api_key);
        // 后端是 language 的真源；前端 i18n 启动初值是 en-US，这里同步到用户偏好。
        // 仅当与当前不同才 changeLanguage 以避免无效 re-render。
        const i18n = (await import("./i18n")).default;
        if (c.language && c.language !== i18n.language) {
          await i18n.changeLanguage(c.language);
        }
      })
      .catch(() => {
        // 不重试：banner 默认不显示（apiKeyConfigured=null），用户进 Settings 自然能配
      });
  }, []);

  // 切 view 时 boundary 自动 reset，避免上一个 view 的错误把新 view 也卡死。
  const activeView = useUiStore((s) => s.activeView);

  return (
    <div className={styles.shell} data-component="Shell">
      <div className={styles.sidebarSlot}>
        <ErrorBoundary scope="Sidebar">
          <Sidebar />
        </ErrorBoundary>
      </div>
      <div className={styles.main} data-component="Main">
        <ErrorBoundary scope="Titlebar">
          <Titlebar />
        </ErrorBoundary>
        <div className={styles.content} data-component="Content">
          <ErrorBoundary key={activeView} scope={`view:${activeView}`}>
            <ActiveView />
          </ErrorBoundary>
        </div>
      </div>
      <ErrorBoundary scope="CommandPalette">
        <CommandPalette />
      </ErrorBoundary>
      <ErrorBoundary scope="MissionComposer">
        <MissionComposer />
      </ErrorBoundary>
      {/* App-level Planner 浮窗：跨 view 持久，签约/规划等长流程任意切换都能看见进度。 */}
      <ErrorBoundary scope="PlannerProgressOverlay">
        <PlannerProgressOverlay />
      </ErrorBoundary>
    </div>
  );
}
