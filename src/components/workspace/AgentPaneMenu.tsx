import { useState, useCallback, useEffect } from "react";
import { useTranslation } from "react-i18next";
import * as DropdownMenu from "@radix-ui/react-dropdown-menu";
import { commands } from "../../ipc";
import type { Agent } from "../../stores/agent-store";
import { ReworkRequestDialog } from "../mission/ReworkRequestDialog";
import styles from "./AgentPaneMenu.module.css";

interface AgentPaneMenuProps {
  agent: Agent;
}

export function AgentPaneMenu({ agent }: AgentPaneMenuProps) {
  const { t } = useTranslation("workspace");
  const { t: tc } = useTranslation("common");
  const [noteOpen, setNoteOpen] = useState(false);
  const [noteText, setNoteText] = useState("");
  const [confirmKill, setConfirmKill] = useState(false);
  const [reworkOpen, setReworkOpen] = useState(false);

  const isRunning = agent.status === "running";

  // Esc 关闭便签弹层：监听 document 而不是依赖事件冒泡，避免焦点被
  // Radix 菜单的关闭后焦点归还逻辑移走后 Esc 失效。
  useEffect(() => {
    if (!noteOpen) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        setNoteOpen(false);
      }
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [noteOpen]);

  const handleSendNote = useCallback(async () => {
    if (!noteText.trim()) return;
    try {
      await commands.injectAgentNote({ agent_id: agent.id, note: noteText.trim() });
      setNoteText("");
      setNoteOpen(false);
    } catch (e) {
      console.warn("[workspace] inject note failed", e);
    }
  }, [agent.id, noteText]);

  const handlePause = useCallback(async () => {
    try {
      await commands.stopAgent(agent.id);
    } catch (e) {
      console.warn("[workspace] pause agent failed", e);
    }
  }, [agent.id]);

  /**
   * FR-04.2 Kill + Restart：两段式确认。
   *
   * 第一次点必须 preventDefault —— Radix 的 Item 默认 select 后就关菜单，
   * 而 onOpenChange 会把 confirmKill 重置回 false，确认态根本活不到第二次点击。
   */
  const handleKill = useCallback(
    async (e: Event) => {
      if (!confirmKill) {
        e.preventDefault();
        setConfirmKill(true);
        return;
      }
      try {
        // restart_agent = cancel + 把 task 打回 ready，交给 scheduler 重新分配。
        await commands.restartAgent(agent.id);
      } catch (err) {
        console.warn("[workspace] kill + restart agent failed", err);
      }
      setConfirmKill(false);
    },
    [agent.id, confirmKill],
  );

  return (
    <>
      <DropdownMenu.Root onOpenChange={() => setConfirmKill(false)}>
        <DropdownMenu.Trigger asChild>
          <button className={styles.trigger} type="button" title={t("paneMenu.actionsTitle")}>⋮</button>
        </DropdownMenu.Trigger>
        <DropdownMenu.Portal>
          <DropdownMenu.Content className={styles.content} sideOffset={4} align="end">
            <DropdownMenu.Item
              className={styles.item}
              onSelect={() => setNoteOpen(true)}
            >
              {t("paneMenu.sendNote")}
            </DropdownMenu.Item>
            <DropdownMenu.Item
              className={styles.item}
              disabled={!isRunning}
              onSelect={handlePause}
            >
              {t("paneMenu.pause")}
            </DropdownMenu.Item>
            <DropdownMenu.Separator className={styles.separator} />
            {/* 返工闭环：与下面的 Kill + Restart 是**两件不同的事**，tooltip 必须
                说清楚，否则用户会混用——
                  Kill + Restart：原地重跑这一个 agent，不消耗返工额度，下游不动
                  Rework with feedback：克隆节点 + 级联克隆已跑过的下游，消耗一次额度
                前者用于"这次跑歪了，再来一遍"；后者用于"它的产出是错的，
                依赖它的东西也全都得重来"。 */}
            <DropdownMenu.Item
              className={styles.item}
              onSelect={() => setReworkOpen(true)}
              title={t("paneMenu.reworkHint")}
            >
              {t("paneMenu.rework")}
            </DropdownMenu.Item>
            <DropdownMenu.Item
              className={`${styles.item} ${styles.danger}`}
              disabled={!isRunning}
              onSelect={handleKill}
              title={t("paneMenu.killRestartHint")}
            >
              {confirmKill ? t("paneMenu.confirmKill") : t("paneMenu.killRestart")}
            </DropdownMenu.Item>
          </DropdownMenu.Content>
        </DropdownMenu.Portal>
      </DropdownMenu.Root>

      {noteOpen && (
        <div className={styles.noteOverlay} onClick={() => setNoteOpen(false)}>
          <div
            className={styles.noteDialog}
            role="dialog"
            aria-modal="true"
            aria-label={t("paneMenu.noteDialogTitle", { name: agent.name })}
            onClick={(e) => e.stopPropagation()}
          >
            <div className={styles.noteTitle}>
              {t("paneMenu.noteDialogTitle", { name: agent.name })}
            </div>
            <textarea
              className={styles.noteInput}
              value={noteText}
              onChange={(e) => setNoteText(e.target.value)}
              placeholder={t("paneMenu.notePlaceholder")}
              rows={3}
              autoFocus
              onKeyDown={(e) => {
                if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) handleSendNote();
              }}
            />
            <div className={styles.noteActions}>
              <button className={styles.noteCancel} onClick={() => setNoteOpen(false)} type="button">
                {tc("cancel")}
              </button>
              <button className={styles.noteSend} onClick={handleSendNote} type="button">
                {t("paneMenu.send")}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* 这里没有预算数字：Workspace 手里只有 agent，拿 wavesUsed 得为一个
          菜单项额外拉一次 mission summary。预算真正的裁决在后端，UI 上少一行
          提示不影响正确性——想看用量去 DAG 底部那个 `Rework n/N` 计数片。 */}
      <ReworkRequestDialog
        open={reworkOpen}
        task={{ id: agent.taskId, title: agent.name }}
        onClose={() => setReworkOpen(false)}
      />
    </>
  );
}
