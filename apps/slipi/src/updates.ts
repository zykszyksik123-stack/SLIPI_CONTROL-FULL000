import { invoke } from "@tauri-apps/api/core";
export type UpdateInfo = { version: string; notes: string | null };
export const checkUpdate = () => invoke<UpdateInfo | null>("check_update");
export const installUpdate = (version: string, language: "ru" | "en") => invoke<void>("install_update", { version, language });
