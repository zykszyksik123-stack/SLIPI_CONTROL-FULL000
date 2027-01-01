import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getPreference, setPreference } from "./preferences";
import "./clips-workspace.css";

type Language = "ru" | "en";
type Media = { name: string; path: string; bytes: number; modifiedUnix: number; mediaType: "video" | "photo" };
type Library = { items: Media[]; total: number; matched: number };
type Preview = { thumbnail: string | null; duration: number | null };
type Settings = { fps: number; bitrateMbps: number; replaySeconds: number; folder: string };
type Audio = { systemEnabled: boolean; microphoneEnabled: boolean; systemDevice: string; microphoneDevice: string };
type Source = { id: string; title: string; kind: string; width: number; height: number };
type Capture = { sourceId: string; minimizeOnRecord: boolean };
const text = {
  ru: {
    mediaTimeout: "Обработка медиафайла или устройства заняла слишком много времени. Проверь выбранный файл или устройство и попробуй снова.",
    retry: "Повторить загрузку параметров", preparing: "Загружаем параметры…", replayActive: "Буфер повтора включён", replayFilling: "Буфер ещё заполняется. Дождись записи выбранной длительности и попробуй снова.", replayRestartFailed: "Буфер не смог продолжить запись. Проверь источник и включи его снова.", stopReplayFirst: "Выключи буфер повтора перед началом полной записи.", stopRecordingFirst: "Останови полную запись перед включением буфера повтора.", alreadyRecording: "Запись уже идёт.", notRecording: "Запись уже остановлена.", replayDisabled: "Буфер повтора выключен.", audioError: "Не удалось записать системный звук. Проверь устройство вывода Windows или выключи системный звук в параметрах.", microphoneError: "Не удалось открыть микрофон. Проверь устройство и разрешение Windows или выключи микрофон в параметрах.", invalidName: "Укажи короткое имя без символов \\ / : * ? \" < > | и точки в конце.", duplicateName: "Файл с таким именем уже существует.", matched: "Найдено", shown: "Показано",
    title: "Твои лучшие моменты", lead: "Записывай выбранный экран или окно и сохраняй важное.", library: "Последние файлы", record: "Начать запись", stop: "Остановить и сохранить", recording: "Идёт запись", ready: "Готов к записи", starting: "Подготавливаем запись и ждём первый кадр…", working: "Выполняем…", source: "Источник захвата", refreshSources: "Обновить источники", screen: "Экран", window: "Окно", unavailable: "Выбранный источник недоступен. Выбери его снова.", minimize: "Сворачивать SLIPI перед записью экрана", sourceHint: "Запись экрана захватывает всё, что видно на выбранном дисплее. Запись окна требует открытого, несвёрнутого окна; защищённый и эксклюзивный полноэкранный контент может быть недоступен.", sourceSafe: "SLIPI и его оверлеи исключены из списка окон. Начало записи подтверждается после первого закодированного кадра.", settings: "Параметры записи", quality: "Качество", fps: "Частота кадров", bitrate: "Битрейт", audio: "Звук", system: "Системный звук", microphone: "Микрофон", devices: "Найти микрофоны", defaultMic: "Микрофон по умолчанию", noDevices: "Устройства не найдены. Проверь подключение и доступ к микрофону в Windows.", save: "Сохранить параметры", saved: "Параметры сохранены", folder: "Папка сохранения", chooseFolder: "Изменить", replay: "Мгновенный повтор", replayHint: "Буфер нужно включить заранее. При сохранении он ненадолго останавливается для экспорта, затем продолжает запись.", replayStart: "Включить буфер", replayStop: "Выключить буфер", replaySave: "Сохранить момент", replayLength: "Длительность", seconds: "сек.", replayReady: "Момент сохранён", search: "Найти видео или фото…", newest: "Сначала новые", name: "По имени", size: "По размеру", folderOpen: "Открыть всю папку", refresh: "Обновить", limit: "Показывать", files: "файлов", count: "Всего в папке", limited: "В разделе видны до 4–8 видео и фото за раз. По умолчанию — самые новые. Остальные остаются в папке и не удаляются.", empty: "Первый момент ещё впереди", emptyHint: "Начни запись или выбери папку с видео и фотографиями.", noMatches: "По этому запросу файлов нет", open: "Открыть в проигрывателе Windows", openPhoto: "Открыть фото", rename: "Переименовать", remove: "Удалить", location: "Показать файл", renamePrompt: "Новое имя файла", deleteConfirm: "Удалить этот файл с диска?", opened: "Файл открыт в приложении Windows", preview: "Превью недоступно", photo: "Фото", video: "Видео", error: "Не удалось выполнить действие", ffmpegConfirm: "Для записи и превью нужен FFmpeg. Скачать проверенную сборку сейчас?", downloading: "Загружаем FFmpeg…", captureFail: "Не удалось получить первый кадр. Проверь доступ к экрану и выбранное окно.", finalizeTimeout: "Запись не смогла завершиться за 30 секунд. Проверь свободное место и журнал FFmpeg.", previewTimeout: "Не удалось получить превью за отведённое время.", changed: "Файл сохранён", loading: "Загружаем файлы…", sort: "Сортировка", restoreNotice: "При записи экрана SLIPI сворачивается до захвата первого кадра и возвращается после остановки. Горячая клавиша остановки работает в игре.", note: "Сохранённые настройки источника используются также горячими клавишами и виджетом.",
  },
  en: {
    mediaTimeout: "The media file or device took too long to process. Check the selected file or device and try again.",
    retry: "Retry loading settings", preparing: "Loading settings…", replayActive: "Replay buffer is running", replayFilling: "The buffer is still filling. Wait until the selected duration has been recorded, then try again.", replayRestartFailed: "The buffer could not resume. Check the capture source and enable it again.", stopReplayFirst: "Disable the replay buffer before starting a full recording.", stopRecordingFirst: "Stop the full recording before enabling the replay buffer.", alreadyRecording: "A recording is already running.", notRecording: "The recording has already stopped.", replayDisabled: "The replay buffer is disabled.", audioError: "System audio could not be recorded. Check the Windows output device or disable system audio in settings.", microphoneError: "The microphone could not be opened. Check the device and Windows permission or disable the microphone in settings.", invalidName: "Use a short name without \\ / : * ? \" < > | characters or a trailing period.", duplicateName: "A file with this name already exists.", matched: "Matched", shown: "Shown",
    title: "Your best moments", lead: "Record a chosen display or window and keep what matters.", library: "Recent files", record: "Start recording", stop: "Stop and save", recording: "Recording", ready: "Ready to record", starting: "Preparing capture and waiting for the first frame…", working: "Working…", source: "Capture source", refreshSources: "Refresh sources", screen: "Display", window: "Window", unavailable: "The selected source is unavailable. Select it again.", minimize: "Minimize SLIPI before recording a display", sourceHint: "Display capture records everything visible on that display. Window capture needs an open, non-minimized window; protected and exclusive fullscreen content may be unavailable.", sourceSafe: "SLIPI and its overlays are excluded from the window list. Recording is acknowledged after the first encoded frame.", settings: "Recording settings", quality: "Quality", fps: "Frame rate", bitrate: "Bitrate", audio: "Audio", system: "System audio", microphone: "Microphone", devices: "Find microphones", defaultMic: "Default microphone", noDevices: "No devices found. Check the connection and Windows microphone permission.", save: "Save settings", saved: "Settings saved", folder: "Save folder", chooseFolder: "Change", replay: "Instant replay", replayHint: "Enable the buffer beforehand. Saving briefly pauses capture for export, then resumes the buffer.", replayStart: "Enable buffer", replayStop: "Disable buffer", replaySave: "Save moment", replayLength: "Duration", seconds: "sec", replayReady: "Moment saved", search: "Find a video or photo…", newest: "Newest first", name: "By name", size: "By size", folderOpen: "Open full folder", refresh: "Refresh", limit: "Show", files: "files", count: "Total in folder", limited: "Up to 4–8 videos and photos appear at a time, newest first by default. Other files stay in the folder and are never removed automatically.", empty: "Your first moment is ahead", emptyHint: "Start recording or choose a folder containing videos and photos.", noMatches: "No files match your search", open: "Open in Windows player", openPhoto: "Open photo", rename: "Rename", remove: "Delete", location: "Show file", renamePrompt: "New file name", deleteConfirm: "Delete this file from disk?", opened: "File opened in the Windows application", preview: "Preview unavailable", photo: "Photo", video: "Video", error: "The action could not be completed", ffmpegConfirm: "Recording and previews require FFmpeg. Download a verified build now?", downloading: "Downloading FFmpeg…", captureFail: "Could not receive the first frame. Check screen access and the selected window.", finalizeTimeout: "Recording could not finish within 30 seconds. Check free disk space and the FFmpeg log.", previewTimeout: "The preview could not be generated in time.", changed: "File saved", loading: "Loading files…", sort: "Sort", restoreNotice: "For display recording, SLIPI minimizes before the first frame and returns after stopping. The stop hotkey works in game.", note: "Hotkeys and the widget use these saved capture settings too.",
  },
};

function formatDuration(value: number | null) { if (value === null || !Number.isFinite(value)) return ""; const seconds = Math.max(0, Math.round(value)); return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`; }
function Icon({ kind }: { kind: "record" | "play" | "folder" | "image" }) {
  return <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true">{kind === "record" ? <><circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="4" fill="currentColor" stroke="none"/></> : kind === "play" ? <path d="m9 6 9 6-9 6Z" fill="currentColor" stroke="none"/> : kind === "folder" ? <path d="M3 7V5h7l2 3h9v12H3Z"/> : <><rect x="3" y="3" width="18" height="18" rx="3"/><circle cx="8" cy="8" r="1"/><path d="m4 18 5-6 4 4 3-3 5 5"/></>}</svg>;
}

// A single queue for this window: scrolling cannot spawn one FFmpeg process per card.
const previewCache = new Map<string, Preview>();
let previewTail = Promise.resolve();
function queuedPreview(item: Media, cancelled: () => boolean): Promise<Preview | null> {
  const key = `${item.path}|${item.modifiedUnix}|${item.bytes}`;
  if (previewCache.has(key)) return Promise.resolve(previewCache.get(key)!);
  const request = previewTail.then(async () => {
    if (cancelled()) return null;
    const preview = await invoke<Preview>("clips_preview", { path: item.path });
    previewCache.set(key, preview);
    if (previewCache.size > 32) previewCache.delete(previewCache.keys().next().value!);
    return preview;
  });
  previewTail = request.then(() => undefined, () => undefined);
  return request;
}

function MediaPreview({ item, language }: { item: Media; language: Language }) {
  const [node, setNode] = useState<HTMLDivElement | null>(null);
  const [preview, setPreview] = useState<Preview | null>(null);
  const [finished, setFinished] = useState(false);
  useEffect(() => {
    if (!node) return;
    setPreview(null); setFinished(false);
    let cancelled = false;
    const observer = new IntersectionObserver(entries => {
      if (!entries.some(entry => entry.isIntersecting)) return;
      observer.disconnect();
      void queuedPreview(item, () => cancelled).then(value => { if (!cancelled) { setPreview(value); setFinished(true); } }).catch(() => { if (!cancelled) setFinished(true); });
    }, { rootMargin: "80px" });
    observer.observe(node);
    return () => { cancelled = true; observer.disconnect(); };
  }, [node, item.path, item.bytes, item.modifiedUnix]);
  const t = text[language];
  return <div ref={setNode} className="clips-media-preview">{preview?.thumbnail ? <img src={preview.thumbnail} alt="" loading="lazy" decoding="async"/> : <div className="clips-preview-empty"><Icon kind={item.mediaType === "photo" ? "image" : "play"}/>{finished ? <small>{t.preview}</small> : null}</div>}<span className="clips-media-kind">{item.mediaType === "photo" ? t.photo : t.video}</span>{preview?.duration !== null && preview?.duration !== undefined ? <span className="clips-media-time">{formatDuration(preview.duration)}</span> : null}</div>;
}

export function ClipsWorkspace({ language }: { language: Language }) {
  const t = text[language];
  const [library, setLibrary] = useState<Library>({ items: [], total: 0, matched: 0 });
  const [query, setQuery] = useState(""); const [debouncedQuery, setDebouncedQuery] = useState("");
  const [sort, setSort] = useState("newest"); const [limit, setLimit] = useState(() => getPreference("slipi.clipsVisible") === "4" ? 4 : 8);
  const [settings, setSettings] = useState<Settings>({ fps: 60, bitrateMbps: 12, replaySeconds: 30, folder: "" });
  const [audio, setAudio] = useState<Audio>({ systemEnabled: true, microphoneEnabled: false, systemDevice: "", microphoneDevice: "" });
  const [capture, setCapture] = useState<Capture>({ sourceId: "screen:primary", minimizeOnRecord: true });
  const [sources, setSources] = useState<Source[]>([]); const [devices, setDevices] = useState<string[] | null>(null);
  const [recording, setRecording] = useState(false); const [replay, setReplay] = useState(false);
  const [busy, setBusy] = useState(false); const [loading, setLoading] = useState(true); const [settingsReady, setSettingsReady] = useState(false); const [setupFailed, setSetupFailed] = useState(false); const [message, setMessage] = useState(""); const [failure, setFailure] = useState(false);
  const alive = useRef(true); const request = useRef(0); const statusRequest = useRef(0); const setupRequest = useRef(0); const status = useRef({ recording: false, replay: false }); const actionLock = useRef(false);
  useEffect(() => { alive.current = true; return () => { alive.current = false; ++request.current; ++statusRequest.current; ++setupRequest.current; }; }, []);
  const errorMessage = useCallback((error: unknown) => {
    const detail = String(error);
    if (detail.includes("CAPTURE_SOURCE_UNAVAILABLE")) return t.unavailable;
    if (detail.includes("RECORDER_FINALIZE_TIMEOUT")) return t.finalizeTimeout;
    if (detail.includes("MEDIA_PREVIEW_TIMEOUT")) return t.previewTimeout;
    if (detail.includes("MEDIA_PROCESS_TIMEOUT")) return t.mediaTimeout;
    if (detail.includes("buffer could not restart")) return `${t.replayRestartFailed} ${detail}`;
    if (detail.includes("buffer is still filling")) return t.replayFilling;
    if (detail.includes("Stop the replay buffer")) return t.stopReplayFirst;
    if (detail.includes("Stop the full recording")) return t.stopRecordingFirst;
    if (detail.includes("already in progress")) return t.alreadyRecording;
    if (detail.includes("No recording is running")) return t.notRecording;
    if (detail.includes("Replay buffer is not enabled")) return t.replayDisabled;
    if (detail.includes("already exists")) return t.duplicateName;
    if (detail.includes("Clip name is")) return t.invalidName;
    if (detail.includes("WASAPI") || detail.includes("Windows audio output")) return `${t.audioError} ${detail}`;
    if (detail.includes("MICROPHONE_UNAVAILABLE") || detail.includes("Could not find audio") || detail.includes("Could not run graph")) return `${t.microphoneError} ${detail}`;
    if (detail.includes("first frame")) return `${t.captureFail} ${detail}`;
    return `${t.error}: ${detail}`;
  }, [t]);
  const reload = useCallback(async () => {
    const id = ++request.current; if (alive.current) setLoading(true);
    try { const next = await invoke<Library>("clips_library", { limit, query: debouncedQuery, sort }); if (alive.current && id === request.current) setLibrary(next); }
    catch (error) { if (alive.current && id === request.current) { setMessage(errorMessage(error)); setFailure(true); } }
    finally { if (alive.current && id === request.current) setLoading(false); }
  }, [limit, debouncedQuery, sort, errorMessage]);
  useEffect(() => { const timer = window.setTimeout(() => setDebouncedQuery(query), 220); return () => window.clearTimeout(timer); }, [query]);
  useEffect(() => { void reload(); }, [reload]);
  const syncStatus = useCallback(async () => {
    if (actionLock.current) return;
    const id = ++statusRequest.current;
    const [nextRecording, nextReplay] = await Promise.all([invoke<boolean>("clips_is_recording"), invoke<boolean>("clips_replay_is_enabled")]);
    if (!alive.current || id !== statusRequest.current || actionLock.current) return;
    const ended = (status.current.recording && !nextRecording) || (status.current.replay && !nextReplay);
    status.current = { recording: nextRecording, replay: nextReplay }; setRecording(nextRecording); setReplay(nextReplay);
    if (ended) void reload();
  }, [reload]);
  const loadSetup = async () => {
    const id = ++setupRequest.current;
    setSetupFailed(false); setSettingsReady(false);
    try {
      // Load together so Start can never replace persisted preferences with initial defaults.
      const [nextSettings, nextAudio, nextCapture, nextSources] = await Promise.all([
        invoke<Settings>("clips_settings"), invoke<Audio>("clips_audio_settings"),
        invoke<Capture>("clips_capture_settings"), invoke<Source[]>("clips_capture_sources"),
      ]);
      if (!alive.current || id !== setupRequest.current) return;
      setSettings(nextSettings); setAudio(nextAudio); setCapture(nextCapture); setSources(nextSources); setSettingsReady(true);
    } catch (error) {
      if (alive.current && id === setupRequest.current) { setMessage(errorMessage(error)); setFailure(true); setSetupFailed(true); }
    }
  };
  useEffect(() => {
    void loadSetup();
  }, []);
  useEffect(() => {
    let disposed = false;
    void syncStatus().catch(() => {});
    const changed = () => { void syncStatus().catch(() => {}); void reload(); };
    const listening = listen("slipi-clips-changed", changed).catch(() => () => {});
    window.addEventListener("slipi-native-changed", changed);
    // Only lightweight child-process status is polled; the media folder is never rescanned on a timer.
    const interval = window.setInterval(() => { if (!disposed && !document.hidden) void syncStatus().catch(() => {}); }, 2200);
    return () => { disposed = true; window.clearInterval(interval); window.removeEventListener("slipi-native-changed", changed); void listening.then(unlisten => unlisten()).catch(() => {}); };
  }, [syncStatus, reload]);
  const run = async (task: () => Promise<void>) => {
    if (actionLock.current) return; actionLock.current = true; ++statusRequest.current; setBusy(true); setFailure(false); setMessage("");
    try { await task(); } catch (error) { if (alive.current) { setMessage(errorMessage(error)); setFailure(true); } }
    finally { actionLock.current = false; if (alive.current) { setBusy(false); void syncStatus().catch(() => {}); } }
  };
  const ensureFfmpeg = async () => { if (await invoke<boolean>("clips_ffmpeg_available")) return true; if (!window.confirm(t.ffmpegConfirm)) return false; setMessage(t.downloading); await invoke("clips_ensure_ffmpeg"); return true; };
  const saveSettings = async () => {
    await invoke("clips_capture_settings_save", { settings: capture });
    await invoke("clips_audio_settings_save", { settings: audio });
    const saved = await invoke<Settings>("clips_settings_save", { settings }); if (alive.current) setSettings(saved);
  };
  const start = () => run(async () => { if (!settingsReady || !sources.some(item => item.id === capture.sourceId)) throw new Error("CAPTURE_SOURCE_UNAVAILABLE"); if (!await ensureFfmpeg()) return; await saveSettings(); setMessage(t.starting); await invoke("clips_start", { fps: settings.fps, bitrateMbps: settings.bitrateMbps }); if (alive.current) { status.current.recording = true; setRecording(true); setMessage(t.recording); } });
  const stop = () => run(async () => { await invoke("clips_stop_async"); if (alive.current) { status.current.recording = false; setRecording(false); setMessage(t.changed); await reload(); } });
  const changeFolder = () => run(async () => { const folder = await invoke<string | null>("pick_folder"); if (!folder) return; const saved = await invoke<string>("clips_folder_set", { path: folder }); setSettings(current => ({ ...current, folder: saved })); await reload(); });
  const toggleReplay = () => run(async () => { if (replay) await invoke("clips_replay_stop_async"); else { if (!await ensureFfmpeg()) return; await saveSettings(); setMessage(t.starting); await invoke("clips_replay_start", { fps: settings.fps, bitrateMbps: settings.bitrateMbps, seconds: settings.replaySeconds }); } setMessage(""); });
  const rename = (item: Media) => { const name = window.prompt(t.renamePrompt, item.name.replace(/\.[^.]+$/, "")); if (!name?.trim()) return; void run(async () => { await invoke("clips_rename", { path: item.path, name }); await reload(); }); };
  const selectedSource = sources.find(item => item.id === capture.sourceId);
  const canCapture = settingsReady && !!selectedSource;
  const locked = busy || recording || replay || !settingsReady;
  const size = (bytes: number) => `${(bytes / (bytes >= 1024 ** 3 ? 1024 ** 3 : 1024 ** 2)).toFixed(1)} ${language === "ru" ? bytes >= 1024 ** 3 ? "ГБ" : "МБ" : bytes >= 1024 ** 3 ? "GB" : "MB"}`;
  return <div className="slipi-page clips-workspace"><header className="slipi-page-head"><span className="slipi-kicker">SLIPI CAPTURE</span><h1>{t.title}</h1><p>{t.lead}</p></header>
    <section className={`clips-capture-card ${recording ? "is-recording" : ""}`} aria-busy={busy}><div className="clips-capture-icon"><Icon kind="record"/></div><div className="clips-capture-status"><span className="slipi-kicker">{recording ? "REC" : "SLIPI CAPTURE"}</span><h2>{recording ? t.recording : replay ? t.replayActive : t.ready}</h2><p>{busy ? message || t.working : !settingsReady && !setupFailed ? t.preparing : t.note}</p></div><button disabled={busy || replay || (!recording && !canCapture)} className={recording ? "slipi-danger" : ""} onClick={() => void (recording ? stop() : start())}><Icon kind="record"/>{busy ? t.working : recording ? t.stop : t.record}</button></section>
    {message ? <div className={`clips-notice ${failure ? "is-error" : ""}`} role={failure ? "alert" : "status"}>{message}</div> : null}
    {setupFailed ? <button className="slipi-secondary clips-setup-retry" disabled={busy} onClick={() => void run(loadSetup)}>{t.retry}</button> : null}
    <div className="clips-control-columns"><section className="slipi-panel clips-source-panel"><div className="clips-panel-title"><h2>{t.source}</h2><button className="slipi-secondary" disabled={locked} onClick={() => void run(async () => { setSources(await invoke<Source[]>("clips_capture_sources")); })}>{t.refreshSources}</button></div><label className="clips-field">{t.source}<select aria-label={t.source} disabled={locked} value={capture.sourceId} onChange={event => setCapture(current => ({ ...current, sourceId: event.target.value }))}>{!sources.some(item => item.id === capture.sourceId) ? <option value={capture.sourceId}>{t.unavailable}</option> : null}{sources.map(item => <option value={item.id} key={item.id}>{item.kind === "screen" ? t.screen : t.window} · {item.title} · {item.width}×{item.height}</option>)}</select></label><label className="clips-toggle"><input disabled={locked || selectedSource?.kind !== "screen"} type="checkbox" checked={capture.minimizeOnRecord} onChange={event => setCapture(current => ({ ...current, minimizeOnRecord: event.target.checked }))}/><span>{t.minimize}</span></label><p className="slipi-footnote">{t.sourceHint}</p><p className="slipi-footnote">{capture.minimizeOnRecord && selectedSource?.kind === "screen" ? t.restoreNotice : t.sourceSafe}</p><div className="clips-folder"><div><small>{t.folder}</small><p title={settings.folder}>{settings.folder || "…"}</p></div><button className="slipi-secondary" disabled={locked} onClick={() => void changeFolder()}>{t.chooseFolder}</button></div></section>
    <section className="slipi-panel clips-replay-panel"><span className="slipi-kicker">INSTANT REPLAY</span><h2>{t.replay}</h2><p className="slipi-footnote">{t.replayHint}</p><label className="clips-field">{t.replayLength}<select disabled={locked} value={settings.replaySeconds} onChange={event => setSettings(current => ({ ...current, replaySeconds: Number(event.target.value) }))}>{[15,30,60,120,180,240,300].map(value => <option value={value} key={value}>{value} {t.seconds}</option>)}</select></label><div className="slipi-card-actions"><button disabled={busy || recording || (!replay && !canCapture)} className="slipi-secondary" onClick={() => void toggleReplay()}>{replay ? t.replayStop : t.replayStart}</button><button disabled={busy || !replay} onClick={() => void run(async () => { await invoke("clips_replay_save_async"); setMessage(t.replayReady); await reload(); })}>{t.replaySave}</button></div></section></div>
    <details className="slipi-panel clips-advanced"><summary>{t.settings}</summary><div className="clips-settings-grid"><label className="clips-field">{t.fps}<select disabled={locked} value={settings.fps} onChange={event => setSettings(current => ({ ...current, fps: Number(event.target.value) }))}>{[24,30,60,120].map(value => <option key={value} value={value}>{value} FPS</option>)}</select></label><label className="clips-field">{t.bitrate}<select disabled={locked} value={settings.bitrateMbps} onChange={event => setSettings(current => ({ ...current, bitrateMbps: Number(event.target.value) }))}>{[4,8,12,20,30,40].map(value => <option value={value} key={value}>{value} Mbps</option>)}</select></label><label className="clips-toggle"><input type="checkbox" disabled={locked} checked={audio.systemEnabled} onChange={event => setAudio(current => ({ ...current, systemEnabled: event.target.checked }))}/><span>{t.system}</span></label><label className="clips-toggle"><input type="checkbox" disabled={locked} checked={audio.microphoneEnabled} onChange={event => setAudio(current => ({ ...current, microphoneEnabled: event.target.checked }))}/><span>{t.microphone}</span></label><label className="clips-field">{t.microphone}<select disabled={locked || !audio.microphoneEnabled} value={audio.microphoneDevice} onChange={event => setAudio(current => ({ ...current, microphoneDevice: event.target.value }))}><option value="">{t.defaultMic}</option>{audio.microphoneDevice && !devices?.includes(audio.microphoneDevice) ? <option value={audio.microphoneDevice}>{audio.microphoneDevice}</option> : null}{devices?.map(value => <option value={value} key={value}>{value}</option>)}</select></label><button className="slipi-secondary" disabled={locked} onClick={() => void run(async () => { if (await ensureFfmpeg()) setDevices(await invoke<string[]>("clips_audio_devices")); })}>{t.devices}</button></div>{devices?.length === 0 ? <p className="slipi-footnote">{t.noDevices}</p> : null}<button disabled={locked} onClick={() => void run(async () => { await saveSettings(); setMessage(t.saved); })}>{t.save}</button></details>
    <section className="clips-library"><header className="clips-library-head"><div><h2>{t.library} <span title={t.count}>{library.total}</span></h2><p>{t.limited}</p><p className="clips-result-count" role="status">{t.shown}: {library.items.length} · {debouncedQuery ? t.matched : t.count}: {debouncedQuery ? library.matched : library.total}</p></div><button className="slipi-secondary" disabled={busy} onClick={() => void run(async () => { await invoke("clips_open_location"); })}><Icon kind="folder"/>{t.folderOpen}</button></header><div className="clips-library-toolbar"><input aria-label={t.search} placeholder={t.search} value={query} onChange={event => setQuery(event.target.value)}/><select aria-label={t.sort} value={sort} onChange={event => setSort(event.target.value)}><option value="newest">{t.newest}</option><option value="name">{t.name}</option><option value="size">{t.size}</option></select><label>{t.limit}<select aria-label={t.limit} value={limit} onChange={event => { const value = Number(event.target.value); setLimit(value); setPreference("slipi.clipsVisible", String(value)); }}><option value={4}>4</option><option value={8}>8</option></select></label><button className="slipi-secondary" disabled={loading} onClick={() => void reload()}>{t.refresh}</button></div>
      {loading && library.items.length === 0 ? <p className="clips-empty" role="status">{t.loading}</p> : library.items.length === 0 ? <div className="clips-empty"><Icon kind="play"/><h3>{debouncedQuery ? t.noMatches : t.empty}</h3><p>{debouncedQuery ? "" : t.emptyHint}</p></div> : <div className="clips-media-grid" aria-busy={loading}>{library.items.map(item => <article className="clips-media-card" key={`${item.path}|${item.modifiedUnix}|${item.bytes}`}><button className="clips-media-open" aria-label={`${item.mediaType === "photo" ? t.openPhoto : t.open}: ${item.name}`} disabled={busy} onClick={() => void run(async () => { await invoke("clips_open", { path: item.path }); setMessage(t.opened); })}><MediaPreview item={item} language={language}/><span className="clips-play-badge"><Icon kind={item.mediaType === "photo" ? "image" : "play"}/></span></button><div className="clips-media-info"><h3 title={item.name}>{item.name}</h3><p>{new Date(item.modifiedUnix * 1000).toLocaleString(language === "ru" ? "ru-RU" : "en-US", { dateStyle: "short", timeStyle: "short" })} · {size(item.bytes)}</p><div className="clips-file-actions"><button className="slipi-secondary" disabled={busy} onClick={() => rename(item)}>{t.rename}</button><button className="slipi-secondary" disabled={busy} onClick={() => void run(async () => { await invoke("clips_open_location", { path: item.path }); })} aria-label={`${t.location}: ${item.name}`} title={t.location}><Icon kind="folder"/></button><button className="slipi-danger" disabled={busy} onClick={() => { if (window.confirm(t.deleteConfirm)) void run(async () => { await invoke("clips_delete", { path: item.path }); await reload(); }); }}>{t.remove}</button></div></div></article>)}</div>}
    </section></div>;
}
