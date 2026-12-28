use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use beamdrop_core::config::{BeamDropConfig, DEFAULT_CHUNK_SIZE, DEFAULT_DISCOVERY_PORT};
use beamdrop_core::RunningNode;
use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jint, jstring};
use jni::JNIEnv;
use tokio::runtime::Runtime;

struct GlobalState {
    runtime: Runtime,
    node: Option<RunningNode>,
}

static STATE: OnceLock<Mutex<GlobalState>> = OnceLock::new();

fn state() -> &'static Mutex<GlobalState> {
    STATE.get_or_init(|| {
        let runtime = Runtime::new().expect("create tokio runtime for BeamDrop");
        Mutex::new(GlobalState {
            runtime,
            node: None,
        })
    })
}

fn to_jstring(env: &JNIEnv<'_>, text: &str) -> jstring {
    env.new_string(text)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// Start the embedded BeamDrop HTTP + encrypted peer + discovery server inside Android.
/// Returns a JSON string with status (`url`, `pair_url`, `pin`, `host_token`, `primary_ip`) or `{"error": ...}`.
#[no_mangle]
pub extern "system" fn Java_app_beamdrop_BeamDropNative_startServer(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    device_name: JString<'_>,
    download_dir: JString<'_>,
    http_port: jint,
    peer_port: jint,
    require_approval: jboolean,
) -> jstring {
    let name: String = env
        .get_string(&device_name)
        .map(|s| s.into())
        .unwrap_or_else(|_| "Android Device".to_string());
    let dir: String = env
        .get_string(&download_dir)
        .map(|s| s.into())
        .unwrap_or_else(|_| "/sdcard/Download/BeamDrop".to_string());

    let mut guard = state().lock().unwrap();
    if let Some(ref node) = guard.node {
        let status = guard.runtime.block_on(node.status());
        let json = serde_json::to_string(&status).unwrap_or_else(|_| "{}".into());
        return to_jstring(&env, &json);
    }

    let mut cfg = BeamDropConfig::default();
    cfg.device_name = name;
    cfg.receive_dir = PathBuf::from(dir);
    cfg.http_port = http_port.clamp(1, 65535) as u16;
    cfg.peer_port = peer_port.clamp(1, 65535) as u16;
    cfg.discovery_port = DEFAULT_DISCOVERY_PORT;
    cfg.chunk_size = DEFAULT_CHUNK_SIZE;
    cfg.require_manual_approval = require_approval != 0;

    match guard.runtime.block_on(RunningNode::start(cfg)) {
        Ok(node) => {
            let status = guard.runtime.block_on(node.status());
            guard.node = Some(node);
            let json = serde_json::to_string(&status).unwrap_or_else(|_| "{}".into());
            to_jstring(&env, &json)
        }
        Err(err) => {
            let json = serde_json::json!({ "error": err.to_string() }).to_string();
            to_jstring(&env, &json)
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_app_beamdrop_BeamDropNative_stopServer(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) {
    let mut guard = state().lock().unwrap();
    if let Some(node) = guard.node.take() {
        guard.runtime.block_on(node.shutdown());
    }
}

#[no_mangle]
pub extern "system" fn Java_app_beamdrop_BeamDropNative_getStatus(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
) -> jstring {
    let guard = state().lock().unwrap();
    if let Some(ref node) = guard.node {
        let status = guard.runtime.block_on(node.status());
        let json = serde_json::to_string(&status).unwrap_or_else(|_| "{}".into());
        to_jstring(&env, &json)
    } else {
        to_jstring(&env, r#"{"running":false}"#)
    }
}

#[no_mangle]
pub extern "system" fn Java_app_beamdrop_BeamDropNative_rotatePin(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
) -> jstring {
    let guard = state().lock().unwrap();
    if let Some(ref node) = guard.node {
        let (pin, _) = guard.runtime.block_on(node.state.pairing.rotate_pin());
        let json = serde_json::json!({ "pin": pin }).to_string();
        to_jstring(&env, &json)
    } else {
        to_jstring(&env, r#"{"error":"not running"}"#)
    }
}
