export function getPreference(key: string): string | null { try { return localStorage.getItem(key); } catch { return null; } }
export function setPreference(key: string, value: string): void { try { localStorage.setItem(key,value); } catch { /* Native files remain the source of truth for profiles and recording. */ } }
export function numberPreference(key:string,fallback:number,allowed:readonly number[]):number { const value=Number(getPreference(key)); return allowed.includes(value)?value:fallback; }
