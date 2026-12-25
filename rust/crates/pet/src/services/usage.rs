//! tokens 速度数据源：只读轮询 ZCode 自落库的用量 SQLite，产出 TokenSpeedSample。
//! （原 `src/main/usage-watcher.ts` 的移植。）
//!
//! 为什么直读 DB：ZCode 的 hook 载荷不带 token 用量，而它自己会把每轮/每次调用的
//! 真实用量写进 `~/.zcode/cli/db/db.sqlite`（env ZCODE_HOME 可覆盖）。打开与降级
//! 策略：readOnly + busy timeout 2000ms、打开失败 5s 退避、查询失败弃句柄下一拍
//! 重开（库被重建/迁移时句柄会失效）。桌宠对该库**零写入**（只读连接不写库、
//! 不建 journal、不做 WAL checkpoint）。
//!
//! 轮询模型：
//!   - model_usage 每次模型调用完成就落一行——实时速度盯它的最新完成行，id 变化即新调用；
//!   - turn_usage 只在轮结束后落行（没有 running 态）——轮汇总盯它的最新完成行，
//!     键与 lastTurnKey 一致才认（启动对齐期看到的历史轮不发）；
//!   - 每拍两条小查询（2.5s 周期，post-热页缓存常驻），永远在后台线程。
//!
//! 线程模型：单后台线程 `recv_timeout(poll)` 循环——`poke()` 走 mpsc 立刻插队一轮
//! （Stop 事件让「收工定格」少等一个周期），`stop()` 发消息退出。

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use zcode_pet_core::token_speed::{
    call_speed_per_sec, call_tokens, turn_average_per_sec, turn_key, turn_pure_speed_per_sec,
    ModelCallUsage, TokenSpeedPhase, TokenSpeedSample, TurnGenAggregate, TurnUsageRow, MIN_WINDOW_MS,
};

/// 轮询间隔（ms）默认 2500（与 fox-widget 的 TURN_POLL_MS 同值）。
pub const DEFAULT_POLL_MS: u64 = 2500;
/// 打开失败后的重开退避（ms）：库暂时锁死/被杀时不要每拍都撞。
pub const REOPEN_BACKOFF_MS: u64 = 5000;

// 注意：model_usage 没有 completed_at 索引，直接 ORDER BY completed_at DESC 会每拍全表
// 扫描 + 临时 B 树排序（本机 2.7 万行实测 ~40ms/次，2.5s 一拍≈2% 单核）。ZCode 在调用
// 完成时整行插入（实测 27k 行 rowid 与 completed_at 零逆序），所以先按 rowid 倒序取最近
// 512 条候选、再按 completed_at 选最新——语义不变，耗时降到 <0.3ms。
const CALL_SQL: &str = "SELECT id, session_id, turn_id, output_tokens, reasoning_tokens, \
     started_at, first_token_at, completed_at, duration_ms, time_to_first_token_ms \
     FROM ( \
       SELECT id, session_id, turn_id, output_tokens, reasoning_tokens, \
         started_at, first_token_at, completed_at, duration_ms, time_to_first_token_ms \
       FROM model_usage \
       WHERE completed_at IS NOT NULL AND (output_tokens > 0 OR reasoning_tokens > 0) \
       ORDER BY rowid DESC LIMIT 512 \
     ) \
     ORDER BY completed_at DESC LIMIT 1";

// turn_usage 与 model_usage 同理：没有 completed_at 索引，直接按 COALESCE(...) DESC
// 每拍全表排序（turn 行数少一些但同样白扫）。轮行也是**完成时整行插入**，rowid 与
// 完成时间单调同向；候选窗口给 64（轮粒度远稀于调用，64 轮足够覆盖任何回填乱序）。
const TURN_SQL: &str = "SELECT session_id, turn_id, started_at, first_model_start_at, completed_at, \
     output_tokens, reasoning_tokens \
     FROM ( \
       SELECT session_id, turn_id, started_at, first_model_start_at, completed_at, \
         output_tokens, reasoning_tokens \
       FROM turn_usage ORDER BY rowid DESC LIMIT 64 \
     ) \
     ORDER BY COALESCE(completed_at, started_at) DESC LIMIT 1";

// 轮内聚合（model_usage_session_turn_idx 索引命中）：分子分母统计同一批行——
// 只算带有效生成窗口的行，速度才不会被「有 token 无窗口」的行抬高。
const TURN_AGG_SQL: &str = "SELECT COALESCE(SUM(output_tokens + reasoning_tokens), 0) AS tokens, \
     SUM(completed_at - first_token_at) AS gen_ms \
     FROM model_usage \
     WHERE session_id = ? AND turn_id = ? \
     AND completed_at IS NOT NULL AND first_token_at IS NOT NULL AND completed_at > first_token_at \
     AND (output_tokens > 0 OR reasoning_tokens > 0)";

/// 库文件路径：ZCODE_HOME 覆盖 → 默认 ~/.zcode。
pub fn resolve_usage_db_path() -> PathBuf {
    // ZCODE_HOME 覆盖的是 `.zcode` 这一层（默认 ~/.zcode）；注意别把 .zcode 漏掉
    let zcode_home = std::env::var_os("ZCODE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|v| !v.is_empty())
                .map(|p| PathBuf::from(p).join(".zcode"))
        })
        .unwrap_or_else(std::env::temp_dir);
    zcode_home.join("cli").join("db").join("db.sqlite")
}

enum Msg {
    Poke,
    Stop,
}

pub struct UsageWatcher {
    tx: Sender<Msg>,
}

impl UsageWatcher {
    /// 启动后台轮询（立即对齐一次）。`on_sample` 在后台线程被调（app 侧经 mpsc 转 UI）。
    /// 注意：这个调用本身要拉起线程 + 开一次 SQLite——**不要放在启动关键路径上**
    /// （app 侧延后到首帧之后才调，首帧前没有 Stop 事件，poke 不存在丢失问题）。
    pub fn start(on_sample: impl Fn(TokenSpeedSample) + Send + 'static) -> Self {
        Self::start_with(resolve_usage_db_path(), DEFAULT_POLL_MS, on_sample)
    }

    pub fn start_with(db_path: PathBuf, poll_ms: u64, on_sample: impl Fn(TokenSpeedSample) + Send + 'static) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("usage".into())
            .spawn(move || worker(rx, db_path, poll_ms, Box::new(on_sample)))
            .expect("spawn usage thread");
        Self { tx }
    }

    /// 立即轮询一次（Stop 事件到达时调用——收工定格少等最多一个周期）。
    pub fn poke(&self) {
        let _ = self.tx.send(Msg::Poke);
    }

    /// 停止轮询并关连接。
    #[allow(dead_code)]
    pub fn stop(&self) {
        let _ = self.tx.send(Msg::Stop);
    }
}

struct WatcherState {
    db: Option<Connection>,
    aligned: bool,
    last_call_id: Option<String>,
    last_turn_key: Option<String>,
    final_reported_key: Option<String>,
    last_open_fail_at: Option<Instant>,
    warned: bool,
}

fn worker(rx: Receiver<Msg>, db_path: PathBuf, poll_ms: u64, on_sample: Box<dyn Fn(TokenSpeedSample) + Send>) {
    let mut st = WatcherState {
        db: None,
        aligned: false,
        last_call_id: None,
        last_turn_key: None,
        final_reported_key: None,
        last_open_fail_at: None,
        warned: false,
    };
    // 启动即对齐一次（历史轮不发样本）
    tick(&mut st, &db_path, on_sample.as_ref());
    loop {
        match rx.recv_timeout(Duration::from_millis(poll_ms)) {
            Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(Msg::Poke) => tick(&mut st, &db_path, on_sample.as_ref()),
            Err(RecvTimeoutError::Timeout) => tick(&mut st, &db_path, on_sample.as_ref()),
        }
    }
    st.db = None;
}

fn open_db<'a>(st: &'a mut WatcherState, db_path: &PathBuf) -> Option<&'a Connection> {
    if st.db.is_some() {
        return st.db.as_ref();
    }
    if let Some(at) = st.last_open_fail_at
        && at.elapsed() < Duration::from_millis(REOPEN_BACKOFF_MS) {
            return None;
        }
    match Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Ok(conn) => {
            let _ = conn.busy_timeout(Duration::from_millis(2000));
            // 只读轮询只用两条小查询：把 SQLite 默认 2MB 页缓存压到 512KB，
            // 省常驻内存（RSS 门禁口径）；库本身只读，不改任何持久内容。
            let _ = conn.execute_batch("PRAGMA cache_size=-512;");
            st.db = Some(conn);
            st.db.as_ref()
        }
        Err(e) => {
            st.last_open_fail_at = Some(Instant::now());
            if !st.warned {
                st.warned = true;
                eprintln!("[zcode-pet] tokens 速度：用量库打不开（{e}），角标暂不显示，稍后自动重试");
            }
            None
        }
    }
}

fn tick(st: &mut WatcherState, db_path: &PathBuf, on_sample: &(dyn Fn(TokenSpeedSample) + Send)) {
    if open_db(st, db_path).is_none() {
        return;
    }
    let result = query_once(st, on_sample);
    if let Err(e) = result {
        // 查询失败：句柄可能已失效（库被重建/迁移），丢弃连接下一拍重开
        st.db = None;
        if !st.warned {
            st.warned = true;
            eprintln!("[zcode-pet] tokens 速度：用量库查询失败（{e}），稍后自动重试");
        }
    } else {
        st.warned = false;
    }
}

fn query_once(st: &mut WatcherState, on_sample: &(dyn Fn(TokenSpeedSample) + Send)) -> rusqlite::Result<()> {
    let Some(conn) = st.db.as_ref() else {
        return Ok(());
    };
    let call_row = conn
        .query_row(CALL_SQL, [], map_call_row)
        .optional()?;
    let turn_row = conn.query_row(TURN_SQL, [], map_turn_row).optional()?;
    if call_row.is_none() && turn_row.is_none() {
        return Ok(()); // 空库：保持未对齐，等第一条真实数据再对齐
    }

    if !st.aligned {
        st.aligned = true;
        st.warned = false;
        let call = call_row.as_ref().map(map_call_usage);
        st.last_call_id = call.as_ref().map(|c| c.id.clone());
        st.last_turn_key = call.map(|c| turn_key(&c.session_id, c.turn_id.as_deref()));
        return Ok(());
    }
    st.warned = false;

    // 实时：最新完成调用变化 → 发 live 样本（速度算不出就不发）
    if let Some(row) = &call_row {
        let mapped = map_call_usage(row);
        if st.last_call_id.as_deref() != Some(mapped.id.as_str()) {
            st.last_call_id = Some(mapped.id.clone());
            let key = turn_key(&mapped.session_id, mapped.turn_id.as_deref());
            if st.last_turn_key.as_deref() != Some(key.as_str()) {
                st.last_turn_key = Some(key.clone());
            }
            if let Some(speed) = call_speed_per_sec(&mapped) {
                on_sample(TokenSpeedSample {
                    phase: TokenSpeedPhase::Live,
                    turn_key: key,
                    tok_per_sec: Some(speed),
                    tokens: call_tokens(mapped.output_tokens, mapped.reasoning_tokens),
                    at: now_ms(),
                });
            }
        }
    }

    // 收工：轮行完成且就是刚才在跑的那轮 → 发 final（总量 + 纯生成速度）
    if let Some(row) = &turn_row
        && row.completed_at.is_some() {
            let mapped = map_turn_usage(row);
            let key = turn_key(&mapped.session_id, mapped.turn_id.as_deref());
            let tokens = mapped.output_tokens + mapped.reasoning_tokens;
            if st.last_turn_key.as_deref() == Some(key.as_str())
                && st.final_reported_key.as_deref() != Some(key.as_str())
                && tokens > 0
            {
                st.final_reported_key = Some(key.clone());
                let agg = conn
                    .query_row(
                        TURN_AGG_SQL,
                        params![mapped.session_id, mapped.turn_id],
                        |r| Ok(RawAgg { tokens: r.get(0)?, gen_ms: r.get(1)? }),
                    )
                    .optional()?
                    .unwrap_or(RawAgg { tokens: 0, gen_ms: None });
                let agg = TurnGenAggregate {
                    tokens: agg.tokens,
                    gen_window_ms: agg.gen_ms,
                };
                let speed = turn_pure_speed_per_sec(&agg)
                    .or_else(|| turn_average_per_sec(&mapped, now_ms()));
                on_sample(TokenSpeedSample {
                    phase: TokenSpeedPhase::Final,
                    turn_key: key,
                    tok_per_sec: speed,
                    tokens,
                    at: now_ms(),
                });
            }
        }
    let _ = MIN_WINDOW_MS; // 口径常量由 core 的纯函数内部使用（此处仅引用说明）
    Ok(())
}

struct RawCall {
    id: String,
    session_id: String,
    turn_id: Option<String>,
    output_tokens: i64,
    reasoning_tokens: i64,
    started_at: i64,
    first_token_at: Option<i64>,
    completed_at: Option<i64>,
    duration_ms: Option<i64>,
    time_to_first_token_ms: Option<i64>,
}

struct RawTurn {
    session_id: String,
    turn_id: Option<String>,
    started_at: i64,
    first_model_start_at: Option<i64>,
    completed_at: Option<i64>,
    output_tokens: i64,
    reasoning_tokens: i64,
}

struct RawAgg {
    tokens: i64,
    gen_ms: Option<i64>,
}

fn map_call_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RawCall> {
    Ok(RawCall {
        id: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
        session_id: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
        turn_id: r.get(2)?,
        output_tokens: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
        reasoning_tokens: r.get::<_, Option<i64>>(4)?.unwrap_or(0),
        started_at: r.get::<_, Option<i64>>(5)?.unwrap_or(0),
        first_token_at: r.get(6)?,
        completed_at: r.get(7)?,
        duration_ms: r.get(8)?,
        time_to_first_token_ms: r.get(9)?,
    })
}

fn map_turn_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RawTurn> {
    Ok(RawTurn {
        session_id: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
        turn_id: r.get(1)?,
        started_at: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
        first_model_start_at: r.get(3)?,
        completed_at: r.get(4)?,
        output_tokens: r.get::<_, Option<i64>>(5)?.unwrap_or(0),
        reasoning_tokens: r.get::<_, Option<i64>>(6)?.unwrap_or(0),
    })
}

fn map_call_usage(r: &RawCall) -> ModelCallUsage {
    ModelCallUsage {
        id: r.id.clone(),
        session_id: r.session_id.clone(),
        turn_id: r.turn_id.clone(),
        output_tokens: r.output_tokens,
        reasoning_tokens: r.reasoning_tokens,
        started_at: r.started_at,
        first_token_at: r.first_token_at,
        completed_at: r.completed_at,
        duration_ms: r.duration_ms,
        time_to_first_token_ms: r.time_to_first_token_ms,
    }
}

fn map_turn_usage(r: &RawTurn) -> TurnUsageRow {
    TurnUsageRow {
        session_id: r.session_id.clone(),
        turn_id: r.turn_id.clone(),
        started_at: r.started_at,
        first_model_start_at: r.first_model_start_at,
        completed_at: r.completed_at,
        output_tokens: r.output_tokens,
        reasoning_tokens: r.reasoning_tokens,
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// 建一个最小 schema 的临时库（列与真实库同名列）。
    fn temp_db(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("zpet-usage-{tag}-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE model_usage (
                id TEXT, session_id TEXT, turn_id TEXT, output_tokens INTEGER, reasoning_tokens INTEGER,
                started_at INTEGER, first_token_at INTEGER, completed_at INTEGER, duration_ms INTEGER,
                time_to_first_token_ms INTEGER
            );
            CREATE TABLE turn_usage (
                session_id TEXT, turn_id TEXT, started_at INTEGER, first_model_start_at INTEGER,
                completed_at INTEGER, output_tokens INTEGER, reasoning_tokens INTEGER
            );",
        )
        .unwrap();
        path
    }

    #[test]
    fn 空库对齐后_新调用发_live_完成轮发_final() {
        let path = temp_db("basic");
        // 初始有一条历史完成调用（对齐用，不应发样本）
        {
            let c = Connection::open(&path).unwrap();
            c.execute(
                "INSERT INTO model_usage VALUES ('c0','s1','t0',900,0,1000,1100,11500,10500,100)",
                [],
            )
            .unwrap();
        }
        let samples: Arc<Mutex<Vec<TokenSpeedSample>>> = Arc::default();
        let s2 = samples.clone();
        let watcher = UsageWatcher::start_with(
            path.clone(),
            50,
            move |s| s2.lock().unwrap().push(s),
        );
        // 对齐完成不应有 live
        std::thread::sleep(Duration::from_millis(150));
        assert!(samples.lock().unwrap().is_empty(), "对齐期不应发样本");

        // 新的一次调用完成 → live（986 tok / (30600−20100=10500ms) ≈ 93.9 tok/s）
        {
            let c = Connection::open(&path).unwrap();
            c.execute(
                "INSERT INTO model_usage VALUES ('c1','s1','t1',986,0,20000,20100,30600,10600,100)",
                [],
            )
            .unwrap();
        }
        watcher.poke();
        std::thread::sleep(Duration::from_millis(150));
        let got = samples.lock().unwrap().clone();
        assert_eq!(got.len(), 1, "应有 1 个 live 样本：{got:?}");
        assert_eq!(got[0].phase, TokenSpeedPhase::Live);
        assert_eq!(got[0].turn_key, "s1/t1");
        assert_eq!(got[0].tokens, 986);
        let speed = got[0].tok_per_sec.unwrap();
        assert!((speed - 986.0 / 10500.0 * 1000.0).abs() < 1e-9, "实际 {speed}");

        // 轮完成 → final（纯生成口径：同轮所有调用的 Σtokens/Σ窗口）
        {
            let c = Connection::open(&path).unwrap();
            c.execute(
                "INSERT INTO model_usage VALUES ('c2','s1','t1',1004,0,35000,35100,46500,11500,100)",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO turn_usage VALUES ('s1','t1',19500,20000,47000,1990,0)",
                [],
            )
            .unwrap();
        }
        watcher.poke();
        std::thread::sleep(Duration::from_millis(150));
        let got = samples.lock().unwrap().clone();
        let finals: Vec<_> = got.iter().filter(|s| s.phase == TokenSpeedPhase::Final).collect();
        assert_eq!(finals.len(), 1, "应有 1 个 final：{got:?}");
        assert_eq!(finals[0].turn_key, "s1/t1");
        assert_eq!(finals[0].tokens, 1990);
        // 纯生成窗口 = (30600-20100) + (46500-35100) = 10500+11400 = 21900ms
        let expect = 1990.0 / 21900.0 * 1000.0;
        assert!((finals[0].tok_per_sec.unwrap() - expect).abs() < 1e-9);
        // 重复轮询不重发 final
        watcher.poke();
        std::thread::sleep(Duration::from_millis(120));
        let finals2 = samples.lock().unwrap().iter().filter(|s| s.phase == TokenSpeedPhase::Final).count();
        assert_eq!(finals2, 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn 库不存在时不崩_不产生样本() {
        let path = std::env::temp_dir().join(format!("zpet-usage-missing-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let samples: Arc<Mutex<Vec<TokenSpeedSample>>> = Arc::default();
        let s2 = samples.clone();
        let watcher = UsageWatcher::start_with(path, 30, move |s| s2.lock().unwrap().push(s));
        std::thread::sleep(Duration::from_millis(150));
        assert!(samples.lock().unwrap().is_empty());
        watcher.stop();
    }

    #[test]
    fn turn_sql_rowid候选窗口内仍按完成时间取最新() {
        // 回填乱序场景：先插新轮（completed_at 大），再回填旧轮（completed_at 小、rowid 大）。
        // rowid 候选 + completed_at 排序后最新轮必须是 t2（钉住 SQL 语义，防止回退成全表 rowid 取顶）。
        let path = temp_db("turn-order");
        let c = Connection::open(&path).unwrap();
        c.execute("INSERT INTO turn_usage VALUES ('s1','t2',50000,50000,60000,100,0)", []).unwrap();
        c.execute("INSERT INTO turn_usage VALUES ('s1','t1',1000,1000,2000,50,0)", []).unwrap();
        let row = c
            .query_row(TURN_SQL, [], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .unwrap();
        assert_eq!(row, ("s1".to_string(), "t2".to_string()));
        let _ = std::fs::remove_file(&path);
    }
}
