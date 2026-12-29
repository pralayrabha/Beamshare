export type ThemeMode = "system" | "light" | "dark";

export interface BleDiscoveryStatus {
  supported: boolean;
  active: boolean;
  note: string;
}

export interface EngineStatus {
  device_id: string;
  device_name: string;
  platform: string;
  cert_fingerprint: string;
  transfer_port: number;
  visibility_enabled: boolean;
  local_ips: string[];
  download_dir: string;
  theme: ThemeMode;
  ble: BleDiscoveryStatus;
}

export interface DiscoveredDevice {
  device_id: string;
  device_name: string;
  platform: string;
  ip: string;
  port: number;
  cert_fingerprint?: string | null;
  discovered_via: "mdns" | "udp" | "manual" | string;
}

export interface SelectedFile {
  id: string;
  name: string;
  rel_path: string;
  size: number;
  mime_type: string;
  file_type: string;
  disk_path: string;
}

export interface TransferFileSummary {
  id: string;
  name: string;
  rel_path: string;
  size: number;
  mime_type: string;
  file_type: string;
}

export interface IncomingRequestNotice {
  request_id: string;
  sender_id: string;
  sender_name: string;
  sender_platform: string;
  sender_ip: string;
  total_bytes: number;
  files: TransferFileSummary[];
  expires_in_secs: number;
}

export type TransferState =
  | "connecting"
  | "waiting_approval"
  | "transferring"
  | "completed"
  | "cancelled"
  | "rejected"
  | "failed";

export interface TransferFileSnapshot {
  file_id: string;
  name: string;
  rel_path: string;
  size: number;
  bytes_transferred: number;
  sha256?: string | null;
  sha256_verified: boolean;
  saved_path?: string | null;
  state: TransferState;
}

export interface TransferSnapshot {
  transfer_id: string;
  direction: "send" | "receive";
  peer_name: string;
  peer_ip: string;
  state: TransferState;
  total_bytes: number;
  bytes_transferred: number;
  resumed_bytes: number;
  speed_bps: number;
  current_file: string;
  error?: string | null;
  files: TransferFileSnapshot[];
  created_at_ms: number;
  updated_at_ms: number;
}

export type BeamshareEvent =
  | { type: "devices_updated"; devices: DiscoveredDevice[] }
  | { type: "visibility_changed"; enabled: boolean }
  | { type: "incoming_request"; request: IncomingRequestNotice }
  | { type: "incoming_request_cleared"; request_id: string; reason: string }
  | {
      type: "sender_status";
      transfer_id: string;
      status: string;
      message: string;
      receiver_name?: string | null;
    }
  | { type: "transfer_progress"; transfer: TransferSnapshot }
  | { type: "transfer_completed"; transfer: TransferSnapshot }
  | {
      type: "transfer_cancelled";
      transfer_id: string;
      direction: string;
      reason: string;
      peer_name: string;
    }
  | {
      type: "transfer_failed";
      transfer_id: string;
      direction: string;
      error: string;
      peer_name: string;
    }
  | { type: "notification"; title: string; body: string; level: string };

export type HistoryAction =
  | "send"
  | "receive"
  | "stream"
  | "download"
  | "upload"
  | "move"
  | "copy";

export interface SharedHistoryItem {
  id: string;
  transfer_id: string;
  direction: HistoryAction;
  peer_name: string;
  file_name: string;
  size: number;
  sha256_verified: boolean;
  saved_path?: string | null;
  completed_at_ms: number;
}

export interface UploadedFileInfo {
  name: string;
  size: number;
}

export interface FileServerStatus {
  running: boolean;
  ip: string;
  port: number;
  pin: string;
  root_path: string;
  service_type: string;
  client_connected: boolean;
  all_files_access: boolean;
}

export interface ExplorerDevice {
  name: string;
  host: string;
  port: number;
  platform?: string;
}

export interface RemoteFileEntry {
  name: string;
  path: string;
  is_dir: boolean;
  size: number;
  modified_timestamp: number;
}

export interface ExplorerProgressEvent {
  transfer_id: string;
  kind: "upload" | "download";
  file_name: string;
  file_index: number;
  total_files: number;
  bytes: number;
  total_bytes: number;
  speed_bps: number;
  eta_secs?: number | null;
  done: boolean;
  cancelled: boolean;
  error?: string | null;
}
