// GLM 女仆角色的素材转码工具（2026-10-22 建，10-23 随角色转正入库）：把 素材上游
// 发行包里的 glm 角色动画转码成 zcode-pet 的素材规格。**克隆后必须先跑一次本脚本**，
// 否则代码引用的 24 个英文名动画全部缺失（check:assets 会拦住）。
//
// 背景（为什么这么做）：
// - zcode-pet 的播放几何硬编码在 rust/crates/core/src/constants.rs（640×360 画布、脚底 FEET_Y=330），
//   所以换角色的最省事路径是把外部素材「转码对齐」到同一几何，而不是改窗口/命中区代码。
// - 素材上游 的 GLM 素材是 576×624、30fps 的 VP9-alpha webm（alpha 在 WebM BlockAdditional
//   附加流里），其官方校准（assets 体系内 glm 的 pet-presentation 值）脚底线在 y=595。
//   缩放系数取 346/624≈0.5545 后，595×0.5545≈329.9≈FEET_Y=330，与鱼素材脚底对齐。
// - VP9 的 alpha 必须用 libvpx-vp9 解码才能拿到（ffmpeg 原生 vp9 解码器不带 alpha），
//   编码侧同样必须 libvpx-vp9 + format=yuva420p，否则透明通道丢失/变黑底。
//
// 许可边界：素材上游 素材为 CC BY-NC-SA 等非商用许可，对外分发不允许——私库自用
// 特例下产物已入库（2026-10-27 起）；**转公开前必须 filter-repo 清除素材历史**
// （步骤见 README「素材来源」）。
//
// 用法：node scripts/port-glm-assets.mjs [素材上游 发行包路径]（在 zcode-pet/ 目录下执行）
//       路径给到 release 解压后的任意一层（仓库根 / builds/<版本> / assets）都能认；
//       省略时回落探测同工作区 ../素材上游/素材上游/builds/<最新版本>（仅作者本机布局）。
// 依赖：ffmpeg 在 PATH（或本机常见安装位置）。下载：https://ffmpeg.org
//

import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(here, '..');
const outDir = join(repoRoot, 'assets', 'webm');

// 把调用方给的路径归一到发行包的 assets 层：候选 root 本身、root/assets，
// 以及 root 是 builds 目录时挑版本号最新的一层（上游升级不再钉死 v1.9.0）。
function resolveAiBuddyAssets(input) {
  const roots = input ? [resolve(input)] : [resolve(repoRoot, '..', '素材上游', '素材上游', 'builds')];
  for (const root of roots) {
    for (const dir of [root, join(root, 'assets')]) {
      if (existsSync(join(dir, 'pet-characters', 'glm'))) return dir;
    }
    const versions = existsSync(root)
      ? readdirSync(root)
          .filter((n) => /^v\d/.test(n))
          .sort()
      : [];
    if (versions.length > 0) {
      const assets = join(root, versions.at(-1), 'assets');
      if (existsSync(join(assets, 'pet-characters', 'glm'))) return assets;
    }
  }
  throw new Error(
    `在「${input ?? '../素材上游/素材上游/builds'}」下找不到 pet-characters/glm——` +
      '请把 素材上游 发行包解压后的路径作为参数传入（仓库根 / builds/<版本> / assets 均可）',
  );
}

const FF = /^win/i.test(process.platform) ? 'ffmpeg.exe' : 'ffmpeg';

// 源动作 → zcode-pet/assets/webm/ 下的输出文件名（不含扩展名）。
// 键是 素材上游 pet-characters/glm/（或 interaction-samples/glm/）下的目录名。
const SOURCES = [
  // —— pet-characters：18 个基础/情绪动作 ——
  'idle',
  'working',
  'reviewing',
  'waiting',
  'fail',
  'jump',
  'wave',
  'look',
  'move-left',
  'move-right',
  'emotion-angry',
  'emotion-cheerful',
  'emotion-confused',
  'emotion-exasperated',
  'emotion-frightened',
  'emotion-serious',
  'emotion-shy',
  'emotion-starry',
  // —— interaction-samples：目录带日期后缀，单独映射 ——
  ['sleep-enter-approved-e1-20261020', 'sleep-enter'],
  ['sleep-loop-approved-e1-20261020', 'sleep-loop'],
  ['wake-approved-e1-20261020', 'wake'],
  ['land-recover-approved-e1-20261020', 'land-recover'],
  ['throw-start-approved-e1-20261020', 'throw-start'],
  ['throw-loop-approved-e1-20261020', 'throw-loop'],
];

// 576×624 → 640×360：先把画布等比缩到高 346（宽 320，双数满足 yuva420p），
// 让脚底线 595 落到 ≈329.9，再居中 pad 到 640×360。
// pad 必须显式给 black@0：默认的 black 是不透明的，会把边框区域 alpha 填成 255（黑框）。
const VF = 'scale=320:346:flags=bicubic,pad=640:360:160:0:black@0,format=yuva420p';

function findFfmpeg() {
  const probe = spawnSync(FF, ['-version'], { encoding: 'utf8', shell: false });
  if (probe.status === 0) return FF;
  for (const dir of ['D:\\Program Files\\ffmpeg\\bin', 'C:\\ffmpeg\\bin']) {
    const fallback = join(dir, FF);
    if (spawnSync(`"${fallback}"`, ['-version'], { encoding: 'utf8', shell: true }).status === 0) {
      return fallback;
    }
  }
  throw new Error('找不到 ffmpeg——请安装并加入 PATH（https://ffmpeg.org）');
}

function main() {
  const ffmpeg = findFfmpeg();
  const aiBuddyAssets = resolveAiBuddyAssets(process.argv[2]);
  mkdirSync(outDir, { recursive: true });

  let ok = 0;
  const failed = [];
  for (const entry of SOURCES) {
    const [dir, name] = Array.isArray(entry) ? entry : [entry, entry];
    const src = join(aiBuddyAssets, 'pet-characters', 'glm', dir, 'motion.webm');
    const alt = join(aiBuddyAssets, 'interaction-samples', 'glm', dir, 'motion.webm');
    const input = existsSync(src) ? src : alt;
    if (!existsSync(input)) {
      failed.push(`${dir}: 源文件缺失`);
      continue;
    }
    const dst = join(outDir, `${name}.webm`);
    const r = spawnSync(
      ffmpeg,
      [
        '-v',
        'error',
        '-y',
        // 解码强制 libvpx-vp9：VP9 alpha 走 BlockAdditional 附加流，原生解码器拿不到。
        '-c:v',
        'libvpx-vp9',
        '-i',
        input,
        '-vf',
        VF,
        '-c:v',
        'libvpx-vp9',
        '-b:v',
        '0',
        '-crf',
        '40',
        '-row-mt',
        '1',
        '-an',
        dst,
      ],
      { stdio: ['ignore', 'ignore', 'pipe'], encoding: 'utf8', shell: false },
    );
    if (r.status !== 0) {
      failed.push(`${dir}: ffmpeg 退出 ${r.status} ${r.stderr ?? ''}`.trim());
      continue;
    }
    ok += 1;
    console.log(`✓ ${dir} → assets/webm/${name}.webm`);
  }

  // 托盘/exe 图标：Q 版大头像——从本脚本前面刚转码好的 assets/webm/idle.webm 抽首帧，
  // 裁头部方框缩到 256px（托盘与 brand-electron 共用，Windows 彩色小图标的尺寸上限）。
  // 弃用「group-thumbnails 裁方」旧方案的原因：立绘是长条全身图，裁方后只剩躯干中段，
  // 缩到 16px 认不出是人；Q 版帧脸大居中，小尺寸下依然可辨。解码必须显式 -c:v libvpx-vp9
  // （原生 vp9 解码器不带 alpha，背景会被烤成实色）。idle.webm 缺失（上游动画失败）时
  // 回落旧缩略图方案；两者皆缺只警告不 fail——动画才是硬依赖，图标有内置占位。
  const thumb = join(aiBuddyAssets, 'group-thumbnails', 'glm.png');
  const idleWebm = join(repoRoot, 'assets', 'webm', 'idle.webm');
  const logoDst = join(repoRoot, 'assets', 'logo-glm.png');
  // 取景按 idle.webm 的 640×360 画布钉死（先 scale 归一化再 crop，上游改分辨率也不跑偏）：
  // 方框 224px、左上角 (213,46)——双耳完整入框、下巴到腰腹收底，即设置页/托盘看到的构图。
  const logoSources = existsSync(idleWebm)
    ? [
        {
          label: 'assets/webm/idle.webm 首帧（Q 版大头像）',
          args: [
            '-v',
            'error',
            '-y',
            '-c:v',
            'libvpx-vp9',
            '-i',
            idleWebm,
            '-frames:v',
            '1',
            '-vf',
            'scale=640:360,crop=224:224:213:46,scale=256:256:flags=lanczos',
            logoDst,
          ],
        },
      ]
    : existsSync(thumb)
      ? [
          {
            label: 'group-thumbnails/glm.png（回落：全身立绘裁方）',
            args: [
              '-v',
              'error',
              '-y',
              '-i',
              thumb,
              '-vf',
              'scale=256:256:force_original_aspect_ratio=increase,crop=256:256',
              logoDst,
            ],
          },
        ]
      : [];
  if (logoSources.length === 0) {
    console.warn('⚠ 缺 assets/webm/idle.webm 与 group-thumbnails/glm.png，跳过图标生成（托盘用占位图标）');
  } else {
    const r = spawnSync(ffmpeg, logoSources[0].args, {
      stdio: ['ignore', 'ignore', 'pipe'],
      encoding: 'utf8',
      shell: false,
    });
    if (r.status === 0) console.log(`✓ ${logoSources[0].label} → assets/logo-glm.png`);
    else console.error(`✗ 图标生成失败（跳过，托盘用占位图标）：${r.stderr ?? ''}`.trim());
  }

  console.log(`\n完成 ${ok}/${SOURCES.length}`);
  if (failed.length > 0) {
    for (const f of failed) console.error(`✗ ${f}`);
    process.exitCode = 1;
  }
}

main();
