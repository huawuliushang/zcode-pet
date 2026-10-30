#!/usr/bin/env node
/**
 * 给 Electron 运行时的可执行体「改姓」：electron.exe → zcode-pet.exe，
 * 并用 rcedit 改写版本资源（FileDescription 等）和图标。
 *
 * 为什么必须动二进制：Windows 任务管理器显示的名字和图标来自 exe 文件本身，
 * `app.setName` / `setAppUserModelId` 都影响不到——
 *   · 「详细信息」标签显示的是**文件名**（electron.exe）；
 *   · 「进程」标签显示 exe 版本资源的 FileDescription（官方二进制写着 "Electron"）
 *     和 exe 内嵌的图标资源（官方二进制是 Electron logo）。
 * 给 exe 换名 + 补资源，就是 electron-builder 打包出正式发行 exe 的同款做法，
 * 这里只是把其中"改运行时"这一步拿出来在开发态/插件态就地执行。
 *
 * 两个使用场景：
 *   1. `postinstall`（--dist）：改 `node_modules/electron/dist` 并同步 path.txt，
 *      让 `electron .` 照常工作。npm 重装/升级 electron 会重新解包 dist（新
 *      electron.exe + 上一轮改过名的残留 zcode-pet.exe），本脚本会再跑一遍：
 *      新二进制覆盖旧名、资源重补——所以每一步都必须幂等。
 *   2. `build:plugin`（ensureBranded(RUNTIME)）：给插件自带的 runtime/ 副本改姓，
 *      兼容「runtime 已存在且版本未变（跳过拷贝）」的旧目录：在旧目录里就地改名。
 *
 * 幂等与并发：资源补丁靠 stamp 文件（.zcode-pet-brand）避免每次重跑 rcedit；
 * 但「发生过改名」时强制重补（新解包的二进制带着 Electron 的原始资源）。
 * 桌宠正在运行时 exe 被操作系统锁死，改名/改资源都会 EPERM——**报错直说**，
 * 提示先退出桌宠，绝不静默跳过（否则任务管理器里又出现 electron.exe，
 * 问题看起来"修好了"其实没有）。
 */
import { existsSync, mkdirSync, readFileSync, renameSync, statSync, writeFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const APP_VERSION = JSON.parse(readFileSync(join(ROOT, 'package.json'), 'utf8')).version;

/** 改姓后的可执行体名（要跟 plugin/hooks/*.cmd、notify.mjs 里的候选名保持一致）。 */
const BRAND_EXE = process.platform === 'win32' ? 'zcode-pet.exe' : 'zcode-pet';
const OLD_EXE = process.platform === 'win32' ? 'electron.exe' : 'electron';
const STAMP_FILE = '.zcode-pet-brand';
/**
 * 补丁代次：改过「补什么」就 +1，旧 stamp（旧代次）会触发一次重补。
 * v2 = 版本字符串 + 图标资源（v1 时代只补了版本字符串）。
 * v3 = 图标源换成 Q 版大头像（port-glm-assets.mjs 从 idle.webm 抽帧），
 *      旧代次补进去的是全身立绘裁方——必须重补一次 exe 资源才跟得上。
 */
const STAMP_MARKER = '3';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// ---------- 图标资源 ----------
// 任务管理器进程条目旁边的图标取自 exe 内嵌的图标资源（Electron 官方二进制
// 内嵌的是 Electron logo），光改名字/版本字符串不动它，所以改姓时一并写入
// 自己的图标。图标源跟随托盘的约定（src/main/index.ts startTray）：
// logo-glm.png（GLM 女仆角色素材、素材上游 衍生、非商用许可，私库自用已入库，
// 由 port-glm-assets.mjs 生成）；素材被清除的形态下两图皆缺，跳过图标仅改名。
// 生成的 .ico 缓存在 node_modules/.cache 下，同样不进 git。
const ICON_SIZES = [16, 24, 32, 48, 64, 128, 256];
const ICON_CACHE_DIR = join(ROOT, 'node_modules', '.cache', 'zcode-pet-brand');

/** 缩放脚本由本文件落地成 .ps1 再执行，避免在 spawnSync 参数里拼引号地狱。 */
const RESIZE_PS1 = `
param([string]$Source, [string]$OutDir)
Add-Type -AssemblyName System.Drawing
$src = [System.Drawing.Image]::FromFile($Source)
try {
  foreach ($size in @(${ICON_SIZES.join(',')})) {
    $bmp = New-Object System.Drawing.Bitmap $size, $size
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $scale = [Math]::Min($size / $src.Width, $size / $src.Height)
    $w = [int][Math]::Round($src.Width * $scale)
    $h = [int][Math]::Round($src.Height * $scale)
    $rect = New-Object System.Drawing.Rectangle ([int](($size - $w) / 2)), ([int](($size - $h) / 2)), $w, $h
    # TileFlipXY 抑制双三次采样在图像边缘拉出的半透明脏边
    $ia = New-Object System.Drawing.Imaging.ImageAttributes
    $ia.SetWrapMode([System.Drawing.Drawing2D.WrapMode]::TileFlipXY)
    $g.DrawImage($src, $rect, 0, 0, $src.Width, $src.Height, [System.Drawing.GraphicsUnit]::Pixel, $ia)
    $bmp.Save((Join-Path $OutDir ("{0}.png" -f $size)), [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $ia.Dispose(); $bmp.Dispose()
  }
} finally { $src.Dispose() }
`;

/**
 * 生成（或复用缓存）打包用的 .ico。返回 { path, regenerated }，失败返回 null——
 * 图标失败不该挡住改名，降级成"名字对了、图标还是 Electron 的"。
 *
 * ICO 容器直接嵌 PNG 条目（Vista+ 支持）：每档尺寸一个条目。逐档准备而不是
 * 只塞一张 256 的让系统硬缩，是因为 Windows 显示小图标时取对应档位，
 * 256→16 直接缩会糊成一团。
 */
function ensureIco(log) {
  if (process.platform !== 'win32') return null;
  const source = pickIconSource();
  if (!source) return null;
  const icoPath = join(ICON_CACHE_DIR, 'icon.ico');
  try {
    if (existsSync(icoPath) && statSync(icoPath).mtimeMs >= statSync(source).mtimeMs) {
      return { path: icoPath, regenerated: false };
    }

    const tmp = join(ICON_CACHE_DIR, 'png');
    const ps1 = join(ICON_CACHE_DIR, 'resize.ps1');
    mkdirSync(tmp, { recursive: true });
    writeFileSync(ps1, RESIZE_PS1, 'utf8');
    const run = spawnSync('powershell.exe', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', ps1, source, tmp], {
      timeout: 30000,
    });
    const pngs = ICON_SIZES.map((size) => readFileSync(join(tmp, `${size}.png`)));
    if (run.status !== 0 || pngs.some((b) => b.length === 0)) {
      throw new Error(run.stderr?.toString().trim() || `缩放产物缺失（source=${source}）`);
    }

    // ICO 组装：6 字节 ICONDIR + N × 16 字节 ICONDIRENTRY + 各条目数据。
    // width/height 字段 1 字节，256 记作 0。
    const header = Buffer.alloc(6);
    header.writeUInt16LE(1, 2); // type: 1 = icon
    header.writeUInt16LE(pngs.length, 4);
    const dir = Buffer.alloc(16 * pngs.length);
    let offset = header.length + dir.length;
    pngs.forEach((png, i) => {
      const size = ICON_SIZES[i];
      dir.writeUInt8(size % 256, i * 16);
      dir.writeUInt8(size % 256, i * 16 + 1);
      dir.writeUInt16LE(1, i * 16 + 4); // planes
      dir.writeUInt16LE(32, i * 16 + 6); // bpp
      dir.writeUInt32LE(png.length, i * 16 + 8);
      dir.writeUInt32LE(offset, i * 16 + 12);
      offset += png.length;
    });
    writeFileSync(icoPath, Buffer.concat([header, dir, ...pngs]));
    log(`图标源 ${basename(source)} → ${basename(icoPath)}（${ICON_SIZES.join('/')}px）`);
    return { path: icoPath, regenerated: true };
  } catch (err) {
    console.warn(`[brand-electron] 图标生成失败（跳过图标，仅改名字）：${err.message}`);
    return null;
  }
}

function pickIconSource() {
  // 与 startTray 同约定：logo-glm.png（port-glm-assets.mjs 产物）存在才用；
  // 克隆后未跑转码时跳过图标，仅改 exe 名字与版本串。
  const glm = join(ROOT, 'assets', 'logo-glm.png');
  return existsSync(glm) ? glm : null;
}

/**
 * 带一次重试的执行：刚被改名/杀完进程的 exe 可能被杀毒软件短暂抓住，
 * 800ms 后重试一次；再失败就把真实错误抛出去。
 */
const withRetry = async (fn) => {
  try {
    return await fn();
  } catch {
    await sleep(800);
    return fn();
  }
};

/**
 * 把 dir 里的 Electron 可执行体改姓（改名 + 补版本资源）。
 *
 * 返回 false 表示目录里根本没有 Electron 可执行体（调用方决定是不是错误）；
 * 成功返回 true。重复调用是幂等的。
 */
export async function ensureBranded(dir, { log = () => {} } = {}) {
  const exe = join(dir, BRAND_EXE);
  const old = join(dir, OLD_EXE);
  const stamp = join(dir, STAMP_FILE);

  if (!existsSync(exe) && !existsSync(old)) return false;

  // 图标先于快路径处理：图标源更新也要触发一次重补
  const icon = ensureIco(log);

  let renamed = false;
  if (existsSync(old)) {
    // 覆盖式改名：顺带处理「electron 重新解包后新旧两个 exe 并存」的情况，
    // 保证留下的永远是最新版二进制。
    await withRetry(() => renameSync(old, exe));
    renamed = true;
    log(`${OLD_EXE} → ${BRAND_EXE}`);
  }

  // 没改名、图标没变、补过当前代次的资源 → 什么都不用做（快路径）
  const stamped =
    !renamed && existsSync(stamp) && readFileSync(stamp, 'utf8').trim() === STAMP_MARKER && !icon?.regenerated;
  if (stamped) return true;

  // rcedit 只处理 PE（Windows exe）；其它平台改个名就够了，没有"友好名"一说
  if (process.platform === 'win32') {
    const { rcedit } = await import('rcedit');
    await withRetry(() =>
      rcedit(exe, {
        'version-string': {
          // 任务管理器「进程」标签的友好名；OriginalFilename 保持与新文件名一致
          FileDescription: 'ZCode 桌宠',
          ProductName: 'ZCode Pet',
          OriginalFilename: BRAND_EXE,
        },
        'file-version': APP_VERSION,
        'product-version': APP_VERSION,
        ...(icon ? { icon: icon.path } : {}),
      }),
    );
    log(
      icon
        ? `已改写版本资源与图标：FileDescription="ZCode 桌宠"，版本 ${APP_VERSION}`
        : `已改写版本资源（无图标），版本 ${APP_VERSION}`,
    );
  }

  writeFileSync(stamp, `${STAMP_MARKER}\n`, 'utf8');
  return true;
}

/** 同步 node_modules/electron/path.txt，让 `electron .` 这个 CLI 还能找到改过名的 exe。 */
function syncElectronPathTxt(distDir) {
  const pathTxt = join(dirname(distDir), 'path.txt');
  if (!existsSync(pathTxt)) return; // 没装 electron（不该发生），postinstall 里静默跳过
  // 注意：electron 的 install.js 写这个文件**不带换行**，index.js 读取后直接拿去
  // path.join + existsSync 校验——多一个 \n 就会让校验判假，触发一次完整的重新
  // 下载（还会去删运行中的 dist，被文件锁挡住后报"Electron failed to install"）。
  const want = BRAND_EXE;
  if (readFileSync(pathTxt, 'utf8') !== want) writeFileSync(pathTxt, want, 'utf8');
}

const isDirectRun = (() => {
  try {
    return resolve(process.argv[1] ?? '').toLowerCase() === fileURLToPath(import.meta.url).toLowerCase();
  } catch {
    return false;
  }
})();

if (isDirectRun) {
  const dist = join(ROOT, 'node_modules', 'electron', 'dist');
  if (!existsSync(dist)) {
    console.log('[brand-electron] 没有 node_modules/electron/dist，无事可做');
  } else {
    try {
      const done = await ensureBranded(dist, { log: (m) => console.log(`[brand-electron] ${m}`) });
      syncElectronPathTxt(dist);
      if (!done) {
        console.error('[brand-electron] dist 里找不到 Electron 可执行体，先运行 npm install');
        process.exit(1);
      }
    } catch (err) {
      console.error(`[brand-electron] 改姓失败：${err.message}`);
      console.error('[brand-electron] 大概率是桌宠正在运行（exe 被系统锁住）——');
      console.error('[brand-electron] 请先从托盘退出桌宠（或结束 zcode-pet/electron 进程），再重跑本脚本。');
      process.exit(1);
    }
  }
}
