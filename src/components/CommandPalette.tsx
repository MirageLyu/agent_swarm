import { useState, useCallback, useRef, useEffect, useMemo } from "react";
import { useTranslation } from "react-i18next";
import { useUiStore } from "../stores/ui-store";
import type { Theme } from "../stores/ui-store";
import { useTaskStore } from "../stores/task-store";
import { commands } from "../ipc";
import { formatBackendError } from "../i18n/format-error";
import styles from "./CommandPalette.module.css";

interface PaletteCommand {
  id: string;
  label: string;
  icon: string;
  shortcut?: string;
  /** 命中的字符下标，用于高亮；无查询时为空。 */
  matches?: number[];
  disabled?: boolean;
  action: () => void;
}

/**
 * FR-07.2: 子序列模糊匹配 —— 查询里的字符按顺序出现即算命中，
 * 不要求连续（"nm" 能匹配到 "New Mission"）。
 *
 * 返回命中下标数组用于高亮；不匹配返回 null。
 */
function fuzzyMatch(text: string, query: string): number[] | null {
  const lowerText = text.toLowerCase();
  const lowerQuery = query.toLowerCase();
  const indices: number[] = [];
  let ti = 0;

  for (const ch of lowerQuery) {
    if (ch === " ") continue;
    const found = lowerText.indexOf(ch, ti);
    if (found === -1) return null;
    indices.push(found);
    ti = found + 1;
  }
  return indices;
}

/**
 * 排序打分：连续命中的段越长越靠前，命中位置越靠左越靠前。
 * 让 "rev" 把 "Review" 排在 "Switch to Preflight" 之类的偶然命中之上。
 */
function matchScore(indices: number[]): number {
  if (indices.length === 0) return 0;
  let consecutive = 0;
  for (let i = 1; i < indices.length; i++) {
    if (indices[i] === indices[i - 1] + 1) consecutive++;
  }
  return consecutive * 10 - indices[0];
}

/** 按命中下标把 label 切成高亮 / 非高亮片段。 */
function highlight(label: string, matches?: number[]) {
  if (!matches || matches.length === 0) return label;
  const hit = new Set(matches);
  return label.split("").map((ch, i) =>
    hit.has(i) ? (
      <mark key={i} className={styles.itemMatch}>{ch}</mark>
    ) : (
      <span key={i}>{ch}</span>
    ),
  );
}

export function CommandPalette() {
  const { t } = useTranslation("nav");
  const open = useUiStore((s) => s.commandPaletteOpen);
  const setOpen = useUiStore((s) => s.setCommandPaletteOpen);
  const setActiveView = useUiStore((s) => s.setActiveView);
  const requestNewThread = useUiStore((s) => s.requestNewThread);
  const openMissionComposer = useUiStore((s) => s.openMissionComposer);
  const theme = useUiStore((s) => s.theme);
  const setTheme = useUiStore((s) => s.setTheme);
  const missions = useTaskStore((s) => s.missions);
  const runningMission = missions.find((m) => m.status === "running");

  const [query, setQuery] = useState("");
  const [selectedIndex, setSelectedIndex] = useState(0);
  // FR-07.3 Send Breadcrumb: 选中后切到"输入 breadcrumb 文本"的第二段，
  // 而不是关掉 palette 再让用户去 Workspace 找输入框。
  const [breadcrumbMode, setBreadcrumbMode] = useState(false);
  const [sending, setSending] = useState(false);
  const [sendError, setSendError] = useState<string | null>(null);
  // FR-07: 退场动画。open 变 false 时先渲染 closing 态放完 150ms 再卸载。
  const [closing, setClosing] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);

  const allCommands: PaletteCommand[] = useMemo(
    () => [
      {
        id: "new-thread",
        label: t("paletteCmd.newThread"),
        icon: "✚",
        shortcut: "⌘N",
        action: () => {
          requestNewThread();
          setOpen(false);
        },
      },
      {
        id: "new-mission",
        label: t("paletteCmd.newMission"),
        icon: "🚀",
        action: () => {
          openMissionComposer();
          setOpen(false);
        },
      },
      {
        id: "send-breadcrumb",
        label: t("paletteCmd.sendBreadcrumb"),
        icon: "🍞",
        shortcut: "⌘B",
        // 没有 running mission 时广播无处可去，置灰而不是发出去石沉大海。
        disabled: !runningMission,
        action: () => {
          if (!runningMission) return;
          setQuery("");
          setSendError(null);
          setBreadcrumbMode(true);
        },
      },
      {
        id: "thread",
        label: t("paletteCmd.switchTo", { view: t("thread") }),
        icon: "◉",
        action: () => {
          setActiveView("thread");
          setOpen(false);
        },
      },
      {
        id: "missions",
        label: t("paletteCmd.switchTo", { view: t("missions") }),
        icon: "◎",
        action: () => {
          setActiveView("missions");
          setOpen(false);
        },
      },
      {
        id: "workspace",
        label: t("paletteCmd.switchTo", { view: t("workspace") }),
        icon: "▦",
        action: () => {
          setActiveView("workspace");
          setOpen(false);
        },
      },
      {
        id: "insights",
        label: t("paletteCmd.switchTo", { view: t("insights") }),
        icon: "◔",
        action: () => {
          setActiveView("insights");
          setOpen(false);
        },
      },
      {
        id: "settings",
        label: t("paletteCmd.switchTo", { view: t("settings") }),
        icon: "⚙",
        action: () => {
          setActiveView("settings");
          setOpen(false);
        },
      },
      {
        id: "toggle-theme",
        label: t("paletteCmd.toggleTheme"),
        icon: "◐",
        shortcut: "⌘⇧T",
        action: () => {
          const order: Theme[] = ["system", "light", "dark"];
          const next = order[(order.indexOf(theme) + 1) % order.length];
          setTheme(next);
          setOpen(false);
        },
      },
    ],
    [
      t,
      setActiveView,
      requestNewThread,
      openMissionComposer,
      setOpen,
      theme,
      setTheme,
      runningMission,
    ],
  );

  const filtered = useMemo(() => {
    if (!query.trim()) return allCommands;
    return allCommands
      .map((c) => {
        const matches = fuzzyMatch(c.label, query.trim());
        return matches ? { ...c, matches } : null;
      })
      .filter((c): c is PaletteCommand & { matches: number[] } => c !== null)
      .sort((a, b) => matchScore(b.matches) - matchScore(a.matches));
  }, [query, allCommands]);

  useEffect(() => {
    setSelectedIndex(0);
  }, [filtered]);

  // FR-07 退场动画：open 从 true 变 false 时先播 150ms closing 态再卸载并清空状态。
  // 用 ref 记录上一次的 open，避免首帧（从未打开过）也走一遍退场。
  const prevOpenRef = useRef(open);
  useEffect(() => {
    const wasOpen = prevOpenRef.current;
    prevOpenRef.current = open;

    if (open) {
      setClosing(false);
      inputRef.current?.focus();
      return;
    }
    if (!wasOpen) return;

    setClosing(true);
    const id = setTimeout(() => {
      setClosing(false);
      setQuery("");
      setSelectedIndex(0);
      setBreadcrumbMode(false);
      setSendError(null);
    }, 150);
    return () => clearTimeout(id);
  }, [open]);

  // 切进/切出 breadcrumb 输入态时把焦点拉回输入框（模式切换不重挂 input）。
  useEffect(() => {
    if (open) inputRef.current?.focus();
  }, [breadcrumbMode, open]);

  const handleSendBreadcrumb = useCallback(async () => {
    const text = query.trim();
    if (!text || !runningMission || sending) return;
    setSending(true);
    setSendError(null);
    try {
      await commands.injectMissionNote({ mission_id: runningMission.id, note: text });
      setOpen(false);
    } catch (e) {
      setSendError(formatBackendError(e));
    } finally {
      setSending(false);
    }
  }, [query, runningMission, sending, setOpen]);

  const handleKeyDown = useCallback(
    (e: React.KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        // breadcrumb 输入态下 Esc 先退回命令列表，再按一次才关面板。
        if (breadcrumbMode) {
          setBreadcrumbMode(false);
          setQuery("");
          setSendError(null);
        } else {
          setOpen(false);
        }
        return;
      }

      if (breadcrumbMode) {
        if (e.key === "Enter") {
          e.preventDefault();
          handleSendBreadcrumb();
        }
        return;
      }

      if (e.key === "ArrowDown") {
        e.preventDefault();
        setSelectedIndex((i) => Math.min(i + 1, filtered.length - 1));
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        setSelectedIndex((i) => Math.max(i - 1, 0));
      } else if (e.key === "Enter") {
        e.preventDefault();
        const cmd = filtered[selectedIndex];
        if (cmd && !cmd.disabled) cmd.action();
      }
    },
    [filtered, selectedIndex, setOpen, breadcrumbMode, handleSendBreadcrumb],
  );

  if (!open && !closing) return null;

  return (
    <div
      className={`${styles.overlay} ${closing ? styles.overlayClosing : ""}`}
      onClick={() => setOpen(false)}
    >
      <div
        className={`${styles.palette} ${closing ? styles.paletteClosing : ""}`}
        data-component="CommandPalette"
        onClick={(e) => e.stopPropagation()}
      >
        <input
          ref={inputRef}
          className={styles.input}
          placeholder={
            breadcrumbMode
              ? t("paletteCmd.breadcrumbPlaceholder")
              : t("commandPalettePlaceholder")
          }
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={handleKeyDown}
          disabled={sending}
        />
        {breadcrumbMode ? (
          <div className={styles.list}>
            <div className={styles.breadcrumbHint}>
              {t("paletteCmd.breadcrumbHint", { mission: runningMission?.title ?? "" })}
            </div>
            {sendError && <div className={styles.breadcrumbError}>{sendError}</div>}
          </div>
        ) : (
          <div className={styles.list} role="listbox">
            {filtered.length === 0 ? (
              <div className={styles.empty}>{t("commandPaletteEmpty")}</div>
            ) : (
              filtered.map((cmd, i) => (
                <div
                  key={cmd.id}
                  role="option"
                  aria-selected={i === selectedIndex}
                  aria-disabled={cmd.disabled || undefined}
                  className={`${styles.item} ${i === selectedIndex ? styles.itemSelected : ""} ${
                    cmd.disabled ? styles.itemDisabled : ""
                  }`}
                  onClick={() => !cmd.disabled && cmd.action()}
                  onMouseEnter={() => setSelectedIndex(i)}
                >
                  <span className={styles.itemIcon}>{cmd.icon}</span>
                  <span className={styles.itemLabel}>{highlight(cmd.label, cmd.matches)}</span>
                  {cmd.shortcut && <span className={styles.kbd}>{cmd.shortcut}</span>}
                </div>
              ))
            )}
          </div>
        )}
      </div>
    </div>
  );
}
