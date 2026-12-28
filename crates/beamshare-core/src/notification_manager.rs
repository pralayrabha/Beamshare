use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::device_discovery::DiscoveredDevice;
use crate::transfer_manager::TransferSnapshot;
use crate::transfer_protocol::TransferFileSummary;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IncomingRequestNotice {
    pub request_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub sender_platform: String,
    pub sender_ip: String,
    pub total_bytes: u64,
    pub files: Vec<TransferFileSummary>,
    pub expires_in_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BeamshareEvent {
    DevicesUpdated {
        devices: Vec<DiscoveredDevice>,
    },
    VisibilityChanged {
        enabled: bool,
    },
    IncomingRequest {
        request: IncomingRequestNotice,
    },
    IncomingRequestCleared {
        request_id: String,
        reason: String,
    },
    SenderStatus {
        transfer_id: String,
        status: String,
        message: String,
        receiver_name: Option<String>,
    },
    TransferProgress {
        transfer: TransferSnapshot,
    },
    TransferCompleted {
        transfer: TransferSnapshot,
    },
    TransferCancelled {
        transfer_id: String,
        direction: String,
        reason: String,
        peer_name: String,
    },
    TransferFailed {
        transfer_id: String,
        direction: String,
        error: String,
        peer_name: String,
    },
    Notification {
        title: String,
        body: String,
        level: String,
    },
}

/// Broadcasts real-time state events & OS-ready notifications to Tauri, CLI, or tests.
#[derive(Clone)]
pub struct NotificationManager {
    tx: broadcast::Sender<BeamshareEvent>,
}

impl Default for NotificationManager {
    fn default() -> Self {
        Self::new()
    }
}

impl NotificationManager {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self { tx }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<BeamshareEvent> {
        self.tx.subscribe()
    }

    pub fn emit(&self, event: BeamshareEvent) {
        let _ = self.tx.send(event);
    }

    pub fn notify(&self, title: impl Into<String>, body: impl Into<String>, level: impl Into<String>) {
        self.emit(BeamshareEvent::Notification {
            title: title.into(),
            body: body.into(),
            level: level.into(),
        });
    }
}
