import type {Reply} from './api';

// 插件管理後端回傳的形狀；後端在 core/src/hub/plugins_api.rs 與 core/src/plugins.rs。
export type LoadState = 'loaded' | 'failed' | 'unconfirmed' | 'pending_restart' | 'starting' | 'not_started';
export type RunState = 'pending_restart' | 'not_started' | 'ready' | 'starting' | 'stopped_before_ready' | 'log_rotated';
export interface PluginTarget {minecraft: string; platform: string}
export interface ManagedPlugin {id: string; project_id: string; title: string; version_number: string; filename: string; enabled: boolean; dependency: boolean; identity: string | null; location: 'plugins' | 'disabled' | 'missing'; missing: boolean; modified: boolean; auto_update: boolean}
export interface UnknownPlugin {id: string; filename: string; identity: string | null; version: string | null; kind: string | null; auto_update: false; imported: boolean}
export interface DisabledPlugin {id: string; filename: string; managed: boolean; title: string | null; identity: string | null}
export interface LoadRow {filename: string; identity: string | null; load: LoadState; detail: string | null}
export interface Checkpoint {path: string; created_at: number; uncovered: string[]; bytes: number}
export interface PluginList extends Reply {
  managed: ManagedPlugin[]; unknown: UnknownPlugin[]; disabled: DisabledPlugin[];
  needs_start_checkpoint: boolean; checkpoints: Checkpoint[];
  load: {state: RunState; plugins: LoadRow[]; note: string; recovery: {files: string; data: string}; error?: string};
  target: PluginTarget; inventory_only: boolean; transaction: {blocked: string} | null;
}
export interface PluginHit {project_id: string; slug: string; title: string; description: string; downloads: number; project_type: string}
export interface PluginUpdate {project_id: string; title: string; current_version_number?: string; version_number?: string; error?: string}
export interface PlanChange {relative_path: string; operation: 'replace' | 'park' | 'restore'; before_sha256: string | null; source: string; size: number | null}
export interface PlanFile {project_id?: string; title?: string; version_number?: string; filename: string; size?: number; dependency?: boolean; from?: string | null; to?: string}
export interface PluginPlan extends Reply {
  token: string; target: PluginTarget; changes: PlanChange[]; download_bytes: number; backup: string; text: string;
  notes: {files?: PlanFile[]; file?: {filename: string; identity: string; version: string; size: number}; optional?: unknown[]; warning?: string; action?: string; title?: string};
}
export type PlanKind = 'install' | 'update' | 'import' | 'disable' | 'enable';

// 語音後端回傳的形狀；後端在 core/src/hub/voice_api.rs 與 core/src/voicechat.rs。
export type VoiceLayerState = 'unverified' | 'ok' | 'failed' | 'no_response' | 'error';
export interface VoiceLayer {state: VoiceLayerState; source?: 'platform' | 'user'; label?: string; test_id?: string | null; at?: number; endpoint?: string | null}
export interface VoiceEvidence {kind: 'platform_probe' | 'user_report'; source: 'platform' | 'user'; label: string; test_id: string | null; at: number; current: boolean; matches_server?: boolean;
  network?: 'this_computer' | 'lan' | 'wan' | 'unknown'; endpoint?: string | null; resolved_address?: string | null; state?: string; detail?: string; rtt_ms?: number | null;
  player_test?: 'ok' | 'failed' | 'not_tested'; two_way?: 'ok' | 'failed' | 'not_tested'; tested_at?: string | null}
export interface VoiceConfig {loader: string; path: string; exists: boolean; values: Record<string, string | null>; ambiguous: string | null; error?: string;
  effective: {port: number | null; port_source: 'default' | 'game_port' | 'config' | 'invalid'; bind_address: string; bind_source: string; force_voice_chat: boolean; allow_pings: boolean; game_port: number};
  public_endpoint: {host: string | null; port: number | null; port_from: string} | null; conflicts: {kind: string; port: number; text: string}[]; notes: string[]}
export interface VoiceInstalled {filename: string; folder: string; version: string; disabled: boolean; svc_version: string | null; duplicates: {filename: string}[]; error?: string}
export interface VoiceStatus extends Reply {
  loader: string; minecraft: string; supported: boolean; inventory_only: boolean; running: boolean; client_loader: 'fabric';
  manual?: {text: string; help_url: string | null}; installed?: VoiceInstalled | null; config?: VoiceConfig; suggested_port?: number | null; port_warning?: string;
  other_udp_ports?: number[]; transaction?: {blocked: string} | null; service?: {state: 'not_running' | 'unconfirmed' | 'not_seen' | 'started' | 'failed'; port?: number | null; text: string; line?: string};
  layers?: Record<'local_udp' | 'lan' | 'wan' | 'two_way', VoiceLayer> & {stale: number}; history?: VoiceEvidence[]; test_ids?: string[]; test_ids_current?: string[];
  evidence_notes?: string[]; evidence_context?: {svc_version: string | null; port: number | null; bind: string | null; session: string | null};
}
export interface VoicePlanView extends Reply {
  token: string; action: 'install' | 'configure'; text?: string; svc_version?: string; port_warning?: string; backend?: 'plugins' | 'mods';
  plan?: {changes?: {relative_path?: string; filename?: string; operation?: string; action?: string}[]; files?: {filename: string; size?: number}[]; text?: string};
  changes?: PlanChange[]; notes?: {changes?: {key: string; from: string | null; to: string}[]; warning?: string; notes?: string[]; path?: string};
}
