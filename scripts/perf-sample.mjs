#!/usr/bin/env node
// 性能采样：按秒采 zcode-pet / ffmpeg 进程的「单核 CPU% + 工作集 + 私有内存」并汇总。
//
// 为什么用 Get-Process 双快照差分而不是 Get-Counter：
//   中文 Windows 的性能计数器名是本地化的（'\Process' → '\进程'），英文路径直接查会炸；
//   Process.TotalProcessorTime 差分 / 时间窗 = 占用核数×100（单核口径，与 RUST-REWRITE.md
//   指标表同口径），语言无关。私有内存用 PrivateMemorySize64（私有提交），任务管理器
//   「内存」列（私有工作集）略低于它，作为上限参考。
//
// 用法：
//   node scripts/perf-sample.mjs --seconds 10 --label 搬砖
//   node scripts/perf-sample.mjs --seconds 10 --delay 15 --label 锁屏   # 延迟留给手动锁屏/隐藏
//
// 场景切换（另开终端）：curl -X POST http://127.0.0.1:7411/event -d '{"event":"PreToolUse","payload":{"tool_name":"Bash"}}'
//   停止：curl -X POST http://127.0.0.1:7411/event -d '{"event":"Stop"}'   （约 15s 后回空闲链）

import { spawnSync } from 'node:child_process';

function arg(name, dflt) {
  const i = process.argv.indexOf(`--${name}`);
  return i >= 0 ? process.argv[i + 1] : dflt;
}
const seconds = Number(arg('seconds', 10));
const delay = Number(arg('delay', 0));
const label = arg('label', '');
const names = (arg('names', 'zcode-pet,ffmpeg') || '').split(',').filter(Boolean);

// PowerShell：循环 SECONDS 次，每秒快照一次目标进程（名称匹配 NAMES），输出 JSON 行。
// 每行带 t（采样序号，首拍 -1 只作基线）；同秒同名多实例各自一行，CPU/内存相加得「每秒总量」。
const ps = `
$ErrorActionPreference='SilentlyContinue'
$names=@('${names.join("','")}')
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
if(${delay} -gt 0){ Start-Sleep -Seconds ${delay} }
$prev=Snap
Emit $prev $null 0 (-1)
for($i=0; $i -lt ${seconds}; $i++){
  Start-Sleep -Seconds 1
  $cur=Snap
  Emit $cur $prev 1.0 $i
  $prev=$cur
}
'{"done":true}'
`;

const encoded = Buffer.from(ps, 'utf16le').toString('base64');
const r = spawnSync(
  'powershell.exe',
  ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-EncodedCommand', encoded],
  { encoding: 'utf8', timeout: (seconds + delay + 30) * 1000 },
);
if (r.error) {
  console.error('[perf-sample] PowerShell 执行失败：', r.error.message);
  process.exit(1);
}

// ---- 解析与汇总 ----
// rows[t][name] = 该秒该名所有实例的合计（CPU 相加、内存相加）
const perSec = new Map(); // t -> Map(name -> {cores, wsMb, privMb})
for (const line of (r.stdout || '').split(/\r?\n/)) {
  const t = line.trim();
  if (!t.startsWith('{')) continue;
  let o;
  try {
    o = JSON.parse(t);
  } catch {
    continue;
  }
  if (o.done || o.t === undefined || o.t < 0) continue;
  if (!perSec.has(o.t)) perSec.set(o.t, new Map());
  const bucket = perSec.get(o.t);
  const cur = bucket.get(o.name) ?? { cores: 0, wsMb: 0, privMb: 0 };
  cur.cores += typeof o.cores === 'number' ? o.cores : 0;
  cur.wsMb += o.wsMb;
  cur.privMb += o.privMb;
  bucket.set(o.name, cur);
}
const allNames = [...new Set([...perSec.values()].flatMap((m) => [...m.keys()]))];
if (perSec.size === 0 || allNames.length === 0) {
  console.error('[perf-sample] 没采到目标进程（zcode-pet / ffmpeg 都没在跑？）');
  process.exit(1);
}

const pct = (v) => `${v.toFixed(1)}%`;
console.log(`\n== 性能采样${label ? `：${label}` : ''}（${perSec.size}s，单核 CPU% 口径，同秒多实例已合并）==`);
for (const name of allNames) {
  const perSecond = [...perSec.values()].filter((m) => m.has(name)).map((m) => m.get(name));
  const avg = (f) => perSecond.reduce((a, b) => a + f(b), 0) / perSecond.length;
  const max = (f) => Math.max(...perSecond.map(f));
  console.log(
    `  ${name.padEnd(10)} CPU 单核 avg ${pct(avg((x) => x.cores))} / max ${pct(max((x) => x.cores))}` +
      ` | 工作集 avg ${avg((x) => x.wsMb).toFixed(1)}MB / max ${max((x) => x.wsMb).toFixed(1)}MB` +
      ` | 私有提交 avg ${avg((x) => x.privMb).toFixed(1)}MB`,
  );
}
console.log('');
