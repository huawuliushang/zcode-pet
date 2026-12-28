//! 性能采样（原 scripts/perf-sample.mjs）：按秒采 zcode-pet / ffmpeg 进程的
//! 「单核 CPU% + 工作集 + 私有内存」并汇总。
//!
//! 为什么用 Get-Process 双快照差分而不是 Get-Counter：
//!   中文 Windows 的性能计数器名是本地化的（'\Process' → '\进程'），英文路径直接查会炸；
//!   Process.TotalProcessorTime 差分 / 时间窗 = 占用核数×100（单核口径，与 RUST-REWRITE.md
//!   指标表同口径），语言无关。私有内存用 PrivateMemorySize64（私有提交），任务管理器
//!   「内存」列（私有工作集）略低于它，作为上限参考。
//!
//! 为什么编排搬进 Rust 后里面还是一段 PowerShell：进程度量本身要靠 Windows 的
//! 进程 API/工具，这段固定脚本是最省事的口径（要换就得手写 Win32 FFI，不值）。
//! 参数经 -EncodedCommand（UTF-16LE base64）注入，绕开一切引号转义问题。
//!
//! 用法：
//!   cargo xtask perf --seconds 10 --label 搬砖
//!   cargo xtask perf --seconds 10 --delay 15 --label 锁屏   # 延迟留给手动锁屏/隐藏
//!
//! 场景切换（另开终端）：curl -X POST http://127.0.0.1:7411/event -d '{"event":"PreToolUse","payload":{"tool_name":"Bash"}}'
//!   停止：curl -X POST http://127.0.0.1:7411/event -d '{"event":"Stop"}'   （约 15s 后回空闲链）

use std::collections::BTreeMap;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

const PS_TEMPLATE: &str = r#"
$ErrorActionPreference='SilentlyContinue'
$names=@('__NAMES__')
function Snap {
  $r=@()
  foreach($n in $names){ Get-Process -Name $n -ErrorAction SilentlyContinue | ForEach-Object {
    $r += [pscustomobject]@{n=$_.Name; p=$_.Id; c=$_.TotalProcessorTime.TotalMilliseconds; w=$_.WorkingSet64; v=$_.PrivateMemorySize64} } }
  ,$r
}
function Emit($snap,$prev,$dt,$t){
  foreach($p in $snap){
    $cores=''
    if($prev -and $prev.Count -gt 0){
      $q=$prev | Where-Object { $_.p -eq $p.p }
      if($q){ $cores=[math]::Round((($p.c-$q.c)/1000.0)/$dt*100.0,1) }
    }
    [pscustomobject]@{name=$p.n;pid=$p.p;t=$t;cores=$cores;wsMb=[math]::Round($p.w/1MB,1);privMb=[math]::Round($p.v/1MB,1)} | ConvertTo-Json -Compress
  }
}
if(__DELAY__ -gt 0){ Start-Sleep -Seconds __DELAY__ }
$prev=Snap
Emit $prev $null 0 (-1)
for($i=0; $i -lt __SECONDS__; $i++){
  Start-Sleep -Seconds 1
  $cur=Snap
  Emit $cur $prev 1.0 $i
  $prev=$cur
}
'{"done":true}'
"#;

fn arg_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == name {
            return it.next().map(String::as_str);
        }
    }
    None
}

pub fn run(args: &[String]) -> i32 {
    let seconds: u64 = arg_value(args, "--seconds").and_then(|v| v.parse().ok()).unwrap_or(10);
    let delay: u64 = arg_value(args, "--delay").and_then(|v| v.parse().ok()).unwrap_or(0);
    let label = arg_value(args, "--label").unwrap_or("").to_string();
    let names: Vec<String> = arg_value(args, "--names")
        .map(|v| v.to_string())
        .unwrap_or_else(|| "zcode-pet,ffmpeg".to_string())
        .split(',')
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();

    let ps = PS_TEMPLATE
        .replace("__NAMES__", &names.join("','"))
        .replace("__DELAY__", &delay.to_string())
        .replace("__SECONDS__", &seconds.to_string());
    let encoded = base64_utf16le(&ps);

    let mut child = match Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &encoded])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[perf-sample] PowerShell 执行失败：{e}");
            return 1;
        }
    };
    // spawnSync timeout 的替代：到点强杀（预算 = 采样窗 + 延迟 + 30s 余量）
    let deadline = Instant::now() + Duration::from_secs(seconds + delay + 30);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                eprintln!("[perf-sample] PowerShell 执行失败：{e}");
                return 1;
            }
        }
    }
    let output = match child.wait_with_output() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("[perf-sample] 读取输出失败：{e}");
            return 1;
        }
    };
    let stdout = String::from_utf8_lossy(&output.stdout);

    // ---- 解析与汇总 ----
    // rows[t][name] = 该秒该名所有实例的合计（CPU 相加、内存相加）
    // t 升序排列用 BTreeMap；allNames 保持首次出现顺序（与 JS Set 一致）
    let mut per_sec: BTreeMap<u64, BTreeMap<String, (f64, f64, f64)>> = BTreeMap::new();
    let mut all_names: Vec<String> = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Ok(o) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if o.get("done").is_some_and(|v| v.as_bool().unwrap_or(false)) {
            continue;
        }
        let Some(t) = o.get("t").and_then(Value::as_u64) else {
            continue; // 基线拍 t=-1 只作 prev，不进汇总
        };
        let Some(name) = o.get("name").and_then(Value::as_str).map(String::from) else {
            continue;
        };
        let cores = o.get("cores").and_then(Value::as_f64).unwrap_or(0.0); // 首拍是 ''，按 0
        let ws_mb = o.get("wsMb").and_then(Value::as_f64).unwrap_or(0.0);
        let priv_mb = o.get("privMb").and_then(Value::as_f64).unwrap_or(0.0);
        let bucket = per_sec.entry(t).or_default();
        let cur = bucket.entry(name.clone()).or_insert((0.0, 0.0, 0.0));
        cur.0 += cores;
        cur.1 += ws_mb;
        cur.2 += priv_mb;
        if !all_names.contains(&name) {
            all_names.push(name);
        }
    }
    if per_sec.is_empty() || all_names.is_empty() {
        eprintln!("[perf-sample] 没采到目标进程（zcode-pet / ffmpeg 都没在跑？）");
        return 1;
    }

    let label_part = if label.is_empty() { String::new() } else { format!("：{label}") };
    println!(
        "\n== 性能采样{label_part}（{}s，单核 CPU% 口径，同秒多实例已合并）==",
        per_sec.len()
    );
    for name in &all_names {
        let samples: Vec<&(f64, f64, f64)> = per_sec.values().filter_map(|m| m.get(name)).collect();
        let len = samples.len() as f64;
        let avg = |f: &dyn Fn(&(f64, f64, f64)) -> f64| samples.iter().map(|s| f(s)).sum::<f64>() / len;
        let max = |f: &dyn Fn(&(f64, f64, f64)) -> f64| samples.iter().map(|s| f(s)).fold(f64::NEG_INFINITY, f64::max);
        let (avg_cores, max_cores) = (avg(&|s| s.0), max(&|s| s.0));
        let (avg_ws, max_ws) = (avg(&|s| s.1), max(&|s| s.1));
        let avg_priv = avg(&|s| s.2);
        println!(
            "  {:<10} CPU 单核 avg {:.1}% / max {:.1}% | 工作集 avg {:.1}MB / max {:.1}MB | 私有提交 avg {:.1}MB",
            name, avg_cores, max_cores, avg_ws, max_ws, avg_priv
        );
    }
    println!();
    0
}

/// UTF-16LE 字节流 → 标准 base64（-EncodedCommand 的入参格式）。
/// 不引 base64 crate：就这 20 行，且性能无要求。
fn base64_utf16le(s: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}
