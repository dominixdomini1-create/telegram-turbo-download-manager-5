import React from "react";
import { Check, Loader2, AlertCircle } from "lucide-react";

export type ButtonVariant = "primary" | "secondary" | "ghost" | "danger" | "success";
export type ButtonSize = "xs" | "sm" | "md";
export type ButtonVisualState = "idle" | "loading" | "success" | "error";

export interface ActionButtonProps
  extends Omit<React.ButtonHTMLAttributes<HTMLButtonElement>, "children"> {
  variant?: ButtonVariant;
  size?: ButtonSize;
  visualState?: ButtonVisualState;
  icon?: React.ReactNode;
  loadingLabel?: string;
  successLabel?: string;
  children?: React.ReactNode;
}

const variantClasses: Record<ButtonVariant, string> = {
  primary:
    "bg-sky-600 text-white border border-sky-500/80 hover:bg-sky-500 active:bg-sky-700 dark:bg-sky-500 dark:hover:bg-sky-400 dark:active:bg-sky-600 dark:text-slate-950 font-medium shadow-xs",
  secondary:
    "bg-white text-slate-800 border border-slate-200 hover:bg-slate-50 hover:border-slate-300 active:bg-slate-100 dark:bg-[#171f2e] dark:text-slate-100 dark:border-slate-700/80 dark:hover:bg-[#1e293b] dark:hover:border-slate-600 dark:active:bg-[#141b29]",
  ghost:
    "bg-transparent text-slate-600 border border-transparent hover:bg-slate-200/70 hover:text-slate-900 active:bg-slate-200 dark:text-slate-300 dark:hover:bg-slate-800/80 dark:hover:text-white dark:active:bg-slate-800",
  danger:
    "bg-rose-600/10 text-rose-700 border border-rose-500/30 hover:bg-rose-600 hover:text-white hover:border-rose-600 active:bg-rose-700 dark:bg-rose-500/15 dark:text-rose-300 dark:border-rose-500/35 dark:hover:bg-rose-600 dark:hover:text-white",
  success:
    "bg-emerald-600/12 text-emerald-700 border border-emerald-500/30 hover:bg-emerald-600/20 dark:bg-emerald-500/15 dark:text-emerald-300 dark:border-emerald-500/35",
};

const sizeClasses: Record<ButtonSize, string> = {
  xs: "h-7 px-2.5 text-xs gap-1.5 rounded-md",
  sm: "h-8 px-3 text-xs gap-1.5 rounded-lg",
  md: "h-9 px-4 text-sm gap-2 rounded-lg",
};

/**
 * Reusable interactive desktop button with full state feedback:
 * default, hover, pressed/active scale, loading spinner + duplicate-click lock,
 * brief success checkmark, error icon, disabled styling, and focus-visible ring.
 */
export function ActionButton({
  variant = "secondary",
  size = "sm",
  visualState = "idle",
  icon,
  loadingLabel,
  successLabel,
  disabled,
  className = "",
  type = "button",
  children,
  ...rest
}: ActionButtonProps) {
  const isBusy = visualState === "loading";
  const isDisabled = Boolean(disabled || isBusy);

  const effectiveVariant: ButtonVariant =
    visualState === "success"
      ? "success"
      : visualState === "error"
        ? "danger"
        : variant;

  return (
    <button
      type={type}
      disabled={isDisabled}
      aria-busy={isBusy || undefined}
      className={[
        "inline-flex items-center justify-center whitespace-nowrap shrink-0 select-none",
        "transition-all duration-150 ease-out",
        "active:scale-[0.98] disabled:active:scale-100",
        "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 focus-visible:ring-offset-2 focus-visible:ring-offset-white dark:focus-visible:ring-offset-[#0c1017]",
        "disabled:opacity-50 disabled:cursor-not-allowed cursor-pointer",
        variantClasses[effectiveVariant],
        sizeClasses[size],
        className,
      ].join(" ")}
      {...rest}
    >
      {visualState === "loading" ? (
        <Loader2 className="w-3.5 h-3.5 animate-spin shrink-0" aria-hidden="true" />
      ) : visualState === "success" ? (
        <Check className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
      ) : visualState === "error" ? (
        <AlertCircle className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
      ) : (
        icon && <span className="shrink-0 inline-flex items-center">{icon}</span>
      )}
      {visualState === "loading" && loadingLabel
        ? loadingLabel
        : visualState === "success" && successLabel
          ? successLabel
          : children}
    </button>
  );
}
