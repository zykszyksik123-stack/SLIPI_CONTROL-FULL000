import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";

export type ExportJob = { id: string; state: string; progress: number; output: string | null; error: string | null };
type Proxy = { dataUrl: string; from: number; to: number; total: number };
export const exportActive = (job: ExportJob | null) => !!job && ["running", "verifying"].includes(job.state);

export function MediaEditor({ path, name, language, job, onJob, onClose }: { path: string; name: string; language: "ru" | "en"; job: ExportJob | null; onJob: (job: ExportJob) => void; onClose: () => void }) {
  const ru = language === "ru";
  const [preview, setPreview] = useState<Proxy | null>(null);
  const [total, setTotal] = useState(0); const [from, setFrom] = useState(0); const [to, setTo] = useState(0); const [cursor, setCursor] = useState(0);
  const [target, setTarget] = useState(0); const [busy, setBusy] = useState(false); const [starting, setStarting] = useState(false); const [error, setError] = useState("");
  const current = useRef(0); const initialized = useRef(false); const video = useRef<HTMLVideoElement>(null);
  const dialog = useRef<HTMLElement>(null);
  const active = exportActive(job);
  async function loadPreview(at: number) {
    const id = ++current.current; setBusy(true); setError("");
    try {
      const next = await invoke<Proxy>("media_editor_preview", { path, at: Math.min(Math.max(0, at), Math.max(0, total - 0.1)) });
      if (id !== current.current) return;
      setPreview(next); setTotal(next.total); setCursor(next.from);
      if (!initialized.current) { initialized.current = true; setTo(next.total); }
    } catch (reason) { if (id === current.current) setError(String(reason)); }
    finally { if (id === current.current) setBusy(false); }
  }
  useEffect(() => { void loadPreview(0); return () => { ++current.current; }; }, [path]);
  useEffect(() => { const previous = document.activeElement as HTMLElement | null; dialog.current?.querySelector<HTMLButtonElement>("button")?.focus(); return () => { if (previous?.isConnected) previous.focus(); }; }, [path]);
  useEffect(() => { const listener = (event: KeyboardEvent) => { if (event.key === "Escape") onClose(); }; window.addEventListener("keydown", listener); return () => window.removeEventListener("keydown", listener); }, [onClose]);
  const valid = Number.isFinite(from) && Number.isFinite(to) && from >= 0 && to <= total && to - from >= 0.1;
  const label = (a: string, b: string) => ru ? a : b;
  return createPortal(<div className="clips-modal-backdrop" onMouseDown={event => { if (event.target === event.currentTarget) onClose(); }} onKeyDown={event => { if (event.key !== "Tab") return; const fields = event.currentTarget.querySelectorAll<HTMLElement>("button:not(:disabled),input:not(:disabled),select:not(:disabled),video[controls]"); const first = fields[0], last = fields[fields.length-1]; if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last?.focus(); } else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first?.focus(); } }}><section ref={dialog} className="clips-editor slipi-panel" role="dialog" aria-modal="true" aria-label={label("Обрезка и сжатие видео", "Trim and compress video")}>
    <header><div><h2>{label("Обрезка и сжатие", "Trim and compress")}</h2><p title={name}>{name}</p></div><button className="slipi-secondary" aria-label={label("Закрыть редактор", "Close editor")} onClick={onClose}>✕</button></header>
    <div className="clips-editor-screen" aria-busy={busy}>{preview ? <video key={preview.dataUrl.slice(-70)} ref={video} controls preload="metadata" src={preview.dataUrl} onTimeUpdate={event => setCursor(Math.min(preview.to, preview.from + event.currentTarget.currentTime))}/> : <p>{busy ? label("Создаём лёгкое превью…", "Creating a lightweight preview…") : label("Превью недоступно", "Preview unavailable")}</p>}{busy ? <span className="clips-editor-loading">{label("Готовим превью…", "Preparing preview…")}</span> : null}</div>
    <p className="slipi-footnote">{label("Превью: короткий фрагмент в лёгком качестве. Границы точны до кадра; исходный файл остаётся.", "Preview: a short section in lightweight quality. Boundaries are frame-accurate; the original file stays intact.")}</p>
    {preview ? <p className="clips-result-count">{label("Показан участок", "Preview section")} {preview.from.toFixed(2)}–{preview.to.toFixed(2)} / {total.toFixed(2)} {label("сек.", "sec")}</p> : null}
    <div className="clips-edit-timeline"><label>{label("Начало", "Start")} · {from.toFixed(2)}<input type="range" min={0} max={total || 1} step={0.01} value={from} disabled={!total || active} onChange={event => setFrom(Math.min(Number(event.target.value), Math.max(0, to - 0.1)))}/></label><label>{label("Конец", "End")} · {to.toFixed(2)}<input type="range" min={0} max={total || 1} step={0.01} value={to} disabled={!total || active} onChange={event => setTo(Math.max(Number(event.target.value), from + 0.1))}/></label></div>
    <div className="clips-editor-fields"><label className="clips-field">{label("От, сек.", "From, sec")}<input type="number" min={0} max={Math.max(0, to - 0.1)} step="0.01" value={from} disabled={active} onChange={event => setFrom(Number(event.target.value))}/></label><label className="clips-field">{label("До, сек.", "To, sec")}<input type="number" min={from + 0.1} max={total} step="0.01" value={to} disabled={active} onChange={event => setTo(Number(event.target.value))}/></label><label className="clips-field">{label("Размер копии", "Copy size")}<select value={target} disabled={active} onChange={event => setTarget(Number(event.target.value))}><option value={0}>{label("Исходное качество", "Original quality")}</option>{[8,10,25,50,100].map(value => <option value={value} key={value}>≤ {value} MiB</option>)}</select></label></div>
    <div className="clips-editor-buttons"><button className="slipi-secondary" disabled={busy || !valid} onClick={() => void loadPreview(from)}>{label("Проверить начало", "Preview start")}</button><button className="slipi-secondary" disabled={busy || !valid} onClick={() => void loadPreview(Math.max(from, to - 4))}>{label("Проверить конец", "Preview end")}</button><button className="slipi-secondary" disabled={active || !preview || cursor >= to - 0.1} onClick={() => setFrom(Number(cursor.toFixed(3)))}>{label("Начало здесь", "Set start here")}</button><button className="slipi-secondary" disabled={active || !preview || cursor <= from + 0.1} onClick={() => setTo(Number(cursor.toFixed(3)))}>{label("Конец здесь", "Set end here")}</button></div>
    {!valid && total > 0 ? <p className="clips-error" role="alert">{label("Выбери участок от 0,1 секунды в пределах видео.", "Select at least 0.1 seconds inside the video.")}</p> : null}
    {error || job?.state === "failed" ? <p className="clips-error" role="alert">{error || job?.error}</p> : null}
    {active ? <div className="clips-export-progress"><progress max={1} value={job?.progress ?? 0}/><span>{Math.floor((job?.progress ?? 0) * 100)}% · {job?.state === "verifying" ? label("Проверяем файл", "Verifying file") : label("Обработка", "Processing")}</span><button className="slipi-secondary" onClick={() => void invoke("media_export_cancel", { id: job!.id }).catch(reason => setError(String(reason)))}>{label("Отменить", "Cancel")}</button></div> : <footer><span>{valid ? `${(to - from).toFixed(2)} ${label("сек.", "sec")}` : ""}</span><button disabled={!valid || starting} onClick={async () => { setStarting(true); setError(""); try { onJob(await invoke<ExportJob>("media_export_start", { path, from, to, targetMib: target || null })); } catch (reason) { setError(String(reason)); } finally { setStarting(false); } }}>{starting ? label("Подготавливаем…", "Preparing…") : label("Создать новую копию", "Create new copy")}</button></footer>}
    {job?.state === "done" ? <p role="status">{label("Копия сохранена в галерее.", "The copy was saved to the gallery.")}</p> : job?.state === "cancelled" ? <p role="status">{label("Обработка отменена. Незавершённая копия удалена.", "Processing cancelled. The incomplete copy was removed.")}</p> : null}
  </section></div>, document.body);
}
