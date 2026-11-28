import React from "react";
import { BookOpen, Cpu, Lock, Network, ShieldCheck, Zap } from "lucide-react";
import { useApp } from "../app/ctx";

export function AboutView() {
  const { t } = useApp();

  const archItems = [
    { icon: <Cpu className="w-4 h-4 text-sky-500" />, text: t.aboutArchEngine },
    { icon: <Network className="w-4 h-4 text-emerald-500" />, text: t.aboutArchMtproto },
    { icon: <Lock className="w-4 h-4 text-amber-500" />, text: t.aboutArchSecurity },
    { icon: <Zap className="w-4 h-4 text-violet-500" />, text: t.aboutArchBudget },
  ];

  return (
    <div className="space-y-6 max-w-3xl">
      <div className="flex items-start gap-4">
        <div className="w-11 h-11 rounded-xl bg-sky-600 dark:bg-sky-500 text-white dark:text-slate-950 flex items-center justify-center shrink-0 shadow-xs">
          <Zap className="w-5 h-5" />
        </div>
        <div>
          <div className="flex items-center gap-2">
            <h1 className="text-xl font-semibold tracking-tight text-slate-900 dark:text-slate-50">
              {t.aboutTitle}
            </h1>
            <span className="text-xs font-mono font-semibold text-sky-600 dark:text-sky-400">
              {t.versionTag}
            </span>
          </div>
          <p className="mt-1 text-sm text-slate-500 dark:text-slate-400">
            {t.aboutSubtitle}
          </p>
        </div>
      </div>

      <section className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] p-5 space-y-4">
        <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
          {t.aboutArchTitle}
        </h2>
        <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
          {archItems.map((item, idx) => (
            <div
              key={idx}
              className="rounded-lg bg-slate-50 dark:bg-[#0c1017] border border-slate-200/70 dark:border-slate-800/80 p-3.5 flex items-start gap-3"
            >
              <span className="mt-0.5 shrink-0">{item.icon}</span>
              <p className="text-xs leading-relaxed text-slate-600 dark:text-slate-300">
                {item.text}
              </p>
            </div>
          ))}
        </div>
      </section>

      <section className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] p-5 space-y-3">
        <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100 flex items-center gap-2">
          <ShieldCheck className="w-4 h-4 text-emerald-500" />
          {t.aboutProtocolTitle}
        </h2>
        <ul className="space-y-2 text-xs leading-relaxed text-slate-600 dark:text-slate-300 list-disc ps-5">
          <li>{t.aboutProtocol1}</li>
          <li>{t.aboutProtocol2}</li>
          <li>{t.aboutProtocol3}</li>
        </ul>
      </section>

      <div className="rounded-xl border border-slate-200/80 dark:border-slate-800/80 bg-slate-50 dark:bg-[#0f141d] px-4 py-3 text-xs text-slate-600 dark:text-slate-400 flex items-center gap-2.5">
        <BookOpen className="w-4 h-4 text-sky-500 shrink-0" />
        <span>{t.aboutManualsHint}</span>
      </div>
    </div>
  );
}
