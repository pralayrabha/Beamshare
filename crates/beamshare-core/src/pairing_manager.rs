use std::collections::HashMap;
use std::time::{Duration, Instant};

use rand::rngs::OsRng;
use rand::RngCore;
use subtle::ConstantTimeEq;
use tokio::sync::{oneshot, RwLock};

use crate::notification_manager::IncomingRequestNotice;
use crate::BeamshareError;

const SESSION_TTL: Duration = Duration::from_secs(6 * 3600);

struct ActiveSession {
    sender_id: String,
    transfer_id: String,
    created_at: Instant,
}

struct PendingApproval {
    notice: IncomingRequestNotice,
    responder: oneshot::Sender<bool>,
}

/// Manages receiver approval decisions (never auto-accepts) and CSPRNG session tokens.
pub struct PairingManager {
    pending: RwLock<HashMap<String, PendingApproval>>,
    sessions: RwLock<HashMap<String, ActiveSession>>,
}

impl Default for PairingManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PairingManager {
    pub fn new() -> Self {
        Self {
            pending: RwLock::new(HashMap::new()),
            sessions: RwLock::new(HashMap::new()),
        }
    }

    /// Register an incoming connection request and wait for explicit receiver approval or rejection.
    pub async fn register_pending(
        &self,
        notice: IncomingRequestNotice,
    ) -> oneshot::Receiver<bool> {
        let (tx, rx) = oneshot::channel();
        self.pending.write().await.insert(
            notice.request_id.clone(),
            PendingApproval {
                notice,
                responder: tx,
            },
        );
        rx
    }

    /// Respond to a pending request (`accept = true` or `accept = false`).
    pub async fn respond_to_request(
        &self,
        request_id: &str,
        accept: bool,
    ) -> Result<(), BeamshareError> {
        let entry = self
            .pending
            .write()
            .await
            .remove(request_id)
            .ok_or_else(|| BeamshareError::NotFound("Connection request not found or expired".into()))?;
        let _ = entry.responder.send(accept);
        Ok(())
    }

    /// Remove a pending request (e.g. timeout or sender cancel).
    pub async fn remove_pending(&self, request_id: &str) -> Option<IncomingRequestNotice> {
        self.pending
            .write()
            .await
            .remove(request_id)
            .map(|p| p.notice)
    }

    /// Reject and clear all pending requests (e.g. when receiver turns visibility OFF).
    pub async fn reject_all_pending(&self) -> Vec<String> {
        let drained: Vec<(String, PendingApproval)> = self.pending.write().await.drain().collect();
        let mut ids = Vec::with_capacity(drained.len());
        for (id, entry) in drained {
            let _ = entry.responder.send(false);
            ids.push(id);
        }
        ids
    }

    pub async fn list_pending(&self) -> Vec<IncomingRequestNotice> {
        self.pending
            .read()
            .await
            .values()
            .map(|p| p.notice.clone())
            .collect()
    }

    /// Mint a fresh 256-bit cryptographically random session token for an approved transfer.
    pub async fn issue_session_token(&self, sender_id: &str, transfer_id: &str) -> String {
        let mut buf = [0u8; 32];
        OsRng.fill_bytes(&mut buf);
        let token = hex::encode(buf);
        let mut sessions = self.sessions.write().await;
        Self::prune_sessions(&mut sessions);
        sessions.insert(
            token.clone(),
            ActiveSession {
                sender_id: sender_id.to_string(),
                transfer_id: transfer_id.to_string(),
                created_at: Instant::now(),
            },
        );
        token
    }

    /// Constant-time check that `token` matches an active session bound to `expected_transfer_id`.
    pub async fn verify_session_token(&self, token: &str, expected_transfer_id: &str) -> bool {
        let mut sessions = self.sessions.write().await;
        Self::prune_sessions(&mut sessions);
        let mut valid = false;
        for (stored, sess) in sessions.iter() {
            if stored.len() == token.len() {
                let eq: bool = stored.as_bytes().ct_eq(token.as_bytes()).into();
                if eq && sess.transfer_id == expected_transfer_id {
                    valid = true;
                }
            }
        }
        valid
    }

    pub async fn sender_id_for_token(&self, token: &str) -> Option<String> {
        let mut sessions = self.sessions.write().await;
        Self::prune_sessions(&mut sessions);
        sessions.get(token).map(|s| s.sender_id.clone())
    }

    pub async fn revoke_session(&self, token: &str) {
        self.sessions.write().await.remove(token);
    }

    fn prune_sessions(sessions: &mut HashMap<String, ActiveSession>) {
        let now = Instant::now();
        sessions.retain(|_, s| now.duration_since(s.created_at) < SESSION_TTL);
    }
}
