import { useEffect } from "react";
import { createPortal } from "react-dom";
import styles from "./Toast.module.css";

interface ToastProps {
  message: string;
  visible: boolean;
  onDismiss: () => void;
  /** Auto-dismiss after this many ms. Default 3500. */
  duration?: number;
}

/**
 * Lightweight portal toast. Follows the same React-Portal + position:fixed
 * pattern as TaskNodeTooltip — renders into document.body so it escapes any
 * overflow:hidden ancestor, auto-dismisses after `duration` ms.
 */
export function Toast({ message, visible, onDismiss, duration = 3500 }: ToastProps) {
  useEffect(() => {
    if (!visible) return;
    const id = setTimeout(onDismiss, duration);
    return () => clearTimeout(id);
  }, [visible, onDismiss, duration]);

  if (!visible) return null;

  return createPortal(
    <div
      className={styles.toast}
      role="status"
      aria-live="polite"
      aria-atomic="true"
      onClick={onDismiss}
    >
      {message}
    </div>,
    document.body,
  );
}
