import { useId } from "react";
import styles from "./HintTooltip.module.css";

interface HintTooltipProps {
  /** Explanatory copy shown on hover/focus. */
  text: string;
  /** Accessible label for the exclamation-mark trigger. */
  ariaLabel: string;
}

/**
 * A compact "!" trigger that reveals explanatory copy on hover or keyboard focus.
 * Used to fold settings notes out of the default scan path without hiding them.
 */
export function HintTooltip({ text, ariaLabel }: HintTooltipProps) {
  const tooltipId = useId();
  return (
    <span className={styles.wrap}>
      <button
        type="button"
        className={styles.trigger}
        aria-label={ariaLabel}
        aria-describedby={tooltipId}
      >
        <span aria-hidden="true">!</span>
      </button>
      <span role="tooltip" id={tooltipId} className={styles.tooltip}>
        {text}
      </span>
    </span>
  );
}
