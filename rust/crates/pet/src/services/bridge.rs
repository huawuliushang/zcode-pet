//! 本地事件桥：ZCode 插件的 hook 把事件 POST 到这里，桌宠据此换表情。
//!
//! 契约照搬原 `src/main/bridge.ts`（§4.5 逐条对齐）：
//!   - 只绑 127.0.0.1:7411（端口固定；hook 侧的 `ZCODE_PET_PORT` 兼容在 hook 里）；
//!   - `POST /event`：body ≤1MiB（超 → 413）；接受 `{event, payload}` 或顶层
//!     `hook_event_name` 两种形状；七事件白名单；**未知事件静默 200**（`ignored:true`）
//!     ——hook 不该因为一个不认识的事件就报错；解析失败 → 400；
//!   - `GET /state`：返回状态快照，未就绪 → `{ok:false, reason:'renderer-not-ready'}`；
//!   - `POST /act`：动作点播 `{"action": "..."}` → 接受 200 / 拒绝 400；
//!   - 其余方法/路径 404；一切响应固定 `application/json; charset=utf-8`。
//!
//! 为什么走 HTTP 而不是别的通道：hook 必须**秒回**（挡在 ZCode 工具调用前面），
//! 本机 HTTP 一次往返是毫秒级；只绑回环，局域网碰不到；插件侧不需要常驻进程。
//!
//! 结构：路由判定是纯函数 [`route`]（可单测、不碰 socket），[`BridgeServer`] 只是
//! tiny_http 的同步薄壳（无 tokio/axum 依赖）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};
use zcode_pet_core::constants::{BRIDGE_HOST, BRIDGE_PORT};
use zcode_pet_core::types::ZCodeHookEvent;

/// 请求体大小上限（字节）：hook 载荷很小，1 MiB 足够且能挡住恶意大包。
pub const MAX_BODY: usize = 1024 * 1024;

/// 桥的业务回调（app 侧接入：事件走 mpsc 到 UI 线程，状态读共享快照）。
pub struct BridgeHooks {
    /// 收到合法事件：只把事件名与载荷送进事件循环（不阻塞 HTTP 线程）
    pub on_event: Box<dyn Fn(ZCodeHookEvent, Value) + Send + Sync>,
    /// 返回当前状态快照；None = 渲染端/舞台还没起来
    pub status: Box<dyn Fn() -> Option<Value> + Send + Sync>,
    /// 点播一个动作；返回是否接受
    pub act: Box<dyn Fn(&str) -> bool + Send + Sync>,
}

/// 读到请求体的结果（mm 分离，方便给 route 写单测）。
pub enum BodyOutcome {
    /// 正常读完
    Ok(Vec<u8>),
    /// 超过 MAX_BODY（调用方回 413）
    TooLarge,
}

/// 纯函数路由：按 (method, url, body) 得出 (status_code, json_body)。
/// URL 精确匹配（与 TS 的 `req.url === '/state'` 同语义——带 query 不认）。
pub fn route(method: &str, url: &str, body: BodyOutcome, hooks: &BridgeHooks) -> (u16, Value) {
    if method == "GET" && url == "/state" {
        let snapshot = (hooks.status)();
        return (200, snapshot.unwrap_or_else(|| json!({"ok": false, "reason": "renderer-not-ready"})));
    }

    if method == "POST" && url == "/act" {
        let text = match read_text(body) {
            Some(t) => t,
            None => return (413, json!({"ok": false})),
        };
        let mut action = String::new();
        if let Ok(parsed) = serde_json::from_str::<Value>(&text)
            && let Some(a) = parsed.get("action").and_then(|v| v.as_str()) {
                action = a.to_string();
            }
        let ok = if action.is_empty() { false } else { (hooks.act)(&action) };
        return (if ok { 200 } else { 400 }, json!({ "ok": ok }));
    }

    if method != "POST" || url != "/event" {
        return (404, json!({"ok": false}));
    }

    let text = match read_text(body) {
        Some(t) => t,
        None => return (413, json!({"ok": false})),
    };

    let parsed: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) => return (400, json!({"ok": false})),
    };

    let Some(obj) = parsed.as_object() else {
        return (400, json!({"ok": false}));
    };

    // 载荷形状：{ event, payload } 或直接就是 hook 的 stdin JSON（含 hook_event_name）
    let (event, payload) = match obj.get("payload").and_then(|p| p.as_object()) {
        Some(inner) => {
            let payload = Value::Object(inner.clone());
            let mut event = obj.get("event").and_then(|e| e.as_str()).map(str::to_string);
            if event.is_none()
                && let Some(name) = payload.get("hook_event_name").and_then(|e| e.as_str()) {
                    event = Some(name.to_string());
                }
            (event, payload)
        }
        None => {
            let event = obj.get("hook_event_name").and_then(|e| e.as_str()).map(str::to_string);
            (event, Value::Object(obj.clone()))
        }
    };

    let Some(event_name) = event else {
        // 未知/缺失事件：静默忽略但仍回 200
        return (200, json!({"ok": true, "ignored": true}));
    };
    let Some(event) = ZCodeHookEvent::parse(&event_name) else {
        return (200, json!({"ok": true, "ignored": true}));
    };

    // sink 失败不能让 HTTP 线程炸（TS 里是 try/catch + console.error）
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (hooks.on_event)(event, payload)));
    if let Err(_e) = result {
        eprintln!("[zcode-pet] 处理事件失败");
    }
    (200, json!({"ok": true}))
}

fn read_text(body: BodyOutcome) -> Option<String> {
    match body {
        BodyOutcome::Ok(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
        BodyOutcome::TooLarge => None,
    }
}

/// 跑在独立线程上的 HTTP 服务壳。
pub struct BridgeServer {
    #[allow(dead_code)] // 退出路径（托盘退出/关停）用
    stop: Arc<AtomicBool>,
    addr: String,
}

impl BridgeServer {
    /// 启动桥（后台线程）。绑定失败（端口被占等）返回 Err —— 单实例锁之外的第二道防线。
    pub fn start(hooks: BridgeHooks) -> Result<Self, String> {
        let addr = format!("{BRIDGE_HOST}:{BRIDGE_PORT}");
        let server = tiny_http::Server::http(&addr).map_err(|e| format!("桥绑定 {addr} 失败：{e}"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        std::thread::Builder::new()
            .name("bridge".into())
            .spawn(move || serve(server, hooks, stop_bg))
            .map_err(|e| e.to_string())?;
        Ok(Self { stop, addr })
    }

    pub fn addr(&self) -> &str {
        &self.addr
    }

    #[allow(dead_code)]
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn serve(server: tiny_http::Server, hooks: BridgeHooks, stop: Arc<AtomicBool>) {
    for request in server.incoming_requests() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let mut request = request;
        let method = request.method().as_str().to_string();
        let url = request.url().to_string();
        let body = read_body(request.as_reader());

        let (code, json_body) = route(&method, &url, body, &hooks);
        let text = serde_json::to_string(&json_body).unwrap_or_else(|_| "{\"ok\":false}".into());
        let response = tiny_http::Response::from_string(text)
            .with_status_code(code)
            .with_header(
                tiny_http::Header::from_bytes(
                    "Content-Type",
                    "application/json; charset=utf-8",
                )
                .expect("静态头必合法"),
            );
        let _ = request.respond(response);
    }
}

/// 读体，超过 MAX_BODY 立即判 TooLarge（其余读完）。
fn read_body(reader: &mut dyn std::io::Read) -> BodyOutcome {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return BodyOutcome::Ok(buf),
            Ok(n) => {
                if buf.len() + n > MAX_BODY {
                    return BodyOutcome::TooLarge;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(_) => return BodyOutcome::Ok(buf),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    type EventLog = Arc<Mutex<Vec<(ZCodeHookEvent, Value)>>>;

    fn hooks() -> (EventLog, BridgeHooks) {
        let events: EventLog = Arc::default();
        let e1 = events.clone();
        let h = BridgeHooks {
            on_event: Box::new(move |ev, payload| e1.lock().unwrap().push((ev, payload))),
            status: Box::new(|| Some(json!({"ok": true, "state": "idle"}))),
            act: Box::new(|action| matches!(action, "hello" | "flip" | "replay")),
        };
        (events, h)
    }

    fn body(s: &str) -> BodyOutcome {
        BodyOutcome::Ok(s.as_bytes().to_vec())
    }

    #[test]
    fn get_state_有快照返回快照() {
        let (_, h) = hooks();
        let (code, v) = route("GET", "/state", body(""), &h);
        assert_eq!(code, 200);
        assert_eq!(v, json!({"ok": true, "state": "idle"}));
    }

    #[test]
    fn get_state_无快照返回_renderer_not_ready() {
        let h = BridgeHooks {
            on_event: Box::new(|_, _| {}),
            status: Box::new(|| None),
            act: Box::new(|_| false),
        };
        let (code, v) = route("GET", "/state", body(""), &h);
        assert_eq!(code, 200);
        assert_eq!(v, json!({"ok": false, "reason": "renderer-not-ready"}));
    }

    #[test]
    fn 未匹配路由_404() {
        let (_, h) = hooks();
        assert_eq!(route("GET", "/event", body(""), &h).0, 404);
        assert_eq!(route("GET", "/state?x=1", body(""), &h).0, 404); // 精确匹配
        assert_eq!(route("POST", "/other", body(""), &h).0, 404);
        assert_eq!(route("PUT", "/state", body(""), &h).0, 404);
    }

    #[test]
    fn post_event_两种形状都能派发() {
        let (events, h) = hooks();
        // 形状一：{event, payload}
        let (code, v) = route(
            "POST",
            "/event",
            body(r#"{"event":"PreToolUse","payload":{"hook_event_name":"PreToolUse","tool_name":"Bash"}}"#),
            &h,
        );
        assert_eq!((code, v.clone()), (200, json!({"ok": true})));
        // 形状二：顶层 hook_event_name
        let (code, _) = route(
            "POST",
            "/event",
            body(r#"{"hook_event_name":"UserPromptSubmit","session_id":"s"}"#),
            &h,
        );
        assert_eq!(code, 200);
        let got = events.lock().unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].0, ZCodeHookEvent::PreToolUse);
        assert_eq!(got[0].1["tool_name"], "Bash");
        assert_eq!(got[1].0, ZCodeHookEvent::UserPromptSubmit);
    }

    #[test]
    fn post_event_payload_内_hook_event_name_兜底() {
        let (events, h) = hooks();
        let (code, _) = route(
            "POST",
            "/event",
            body(r#"{"payload":{"hook_event_name":"Stop"}}"#),
            &h,
        );
        assert_eq!(code, 200);
        assert_eq!(events.lock().unwrap()[0].0, ZCodeHookEvent::Stop);
    }

    #[test]
    fn 未知事件静默_200_ignored() {
        let (events, h) = hooks();
        for raw in [
            r#"{"event":"SomeFutureEvent","payload":{}}"#,
            r#"{"event":"PreToolUse"}"#,
            r#"{"no_event_name":1}"#,
        ] {
            let (code, v) = route("POST", "/event", body(raw), &h);
            assert_eq!(code, 200, "raw={raw}");
            assert_eq!(v, json!({"ok": true, "ignored": true}), "raw={raw}");
        }
        assert!(events.lock().unwrap().is_empty());
    }

    #[test]
    fn post_event_坏载荷_400() {
        let (_, h) = hooks();
        assert_eq!(route("POST", "/event", body("not json"), &h).0, 400);
        assert_eq!(route("POST", "/event", body("[1,2,3]"), &h).0, 400);
        assert_eq!(route("POST", "/event", body("\"str\""), &h).0, 400);
        assert_eq!(route("POST", "/event", body("42"), &h).0, 400);
    }

    #[test]
    fn 超限体_413() {
        let (_, h) = hooks();
        assert_eq!(route("POST", "/event", BodyOutcome::TooLarge, &h).0, 413);
        assert_eq!(route("POST", "/act", BodyOutcome::TooLarge, &h).0, 413);
        // 恰好 1MiB 仍放行（阈值是 > MAX）
        let big = format!(
            r#"{{"event":"Stop","payload":{{"pad":"{}"}}}}"#,
            "x".repeat(MAX_BODY - 40)
        );
        assert!(big.len() <= MAX_BODY, "构造误差：{}", big.len());
        assert_eq!(route("POST", "/event", body(&big), &h).0, 200);
    }

    #[test]
    fn post_act_接受与拒绝() {
        let (_, h) = hooks();
        assert_eq!(route("POST", "/act", body(r#"{"action":"hello"}"#), &h), (200, json!({"ok": true})));
        assert_eq!(route("POST", "/act", body(r#"{"action":"nope"}"#), &h), (400, json!({"ok": false})));
        assert_eq!(route("POST", "/act", body("bad"), &h), (400, json!({"ok": false})));
        assert_eq!(route("POST", "/act", body("{}"), &h), (400, json!({"ok": false})));
    }
}
