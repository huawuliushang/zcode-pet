#!/usr/bin/env node
/**
 * 把 zcode-pet 组装成一个**自包含**的 ZCode 插件目录（RUST-REWRITE.md Phase 5 瘦身版）。
 *
 * 为什么需要这一步：ZCode 插件市场安装时会把插件目录复制进自己的版本缓存目录，
 * 插件必须自包含、不依赖源码目录里的 node_modules / lib。
 *
 * Rust 化后的插件布局（约 30MB，此前 Electron 版约 380MB）：
 *   .zcode-plugin/plugin.json     插件清单（commands/hooks 入口声明）
 *   commands/pet.md               /pet 斜命令说明
 *   hooks/hooks.json              七个事件 → `${ZCODE_PLUGIN_ROOT}\zcode-pet-hook.exe`
 *   zcode-pet.exe                 Rust 主程序（GUI 桌宠；带 `hook` 子命令备用；内嵌字体/图标）
 *   zcode-pet-hook.exe            低延迟 hook 入口（~4ms；主 exe 启动要 ~80ms，不能上关键路径）
 *   assets/config.default.jsonc   默认配置（唯一默认值来源）
 *   assets/webm/                  动画素材（原 webm，15.77MB）
 *   assets/ffmpeg/                随包最小 ffmpeg.exe（3.61MB，FFmpeg 9.1，含 LGPL 许可文本）
 *   assets/logo-glm.png           设置页品牌头像 + 托盘图标（运行期按 assets/ 路径读，必须随包）
 *
 * 不再打包：Electron runtime（~350MB）、app/lib、notify 脚本、
 * 上首软糖体.ttf（已 `include_bytes!` 进 exe；仓库里仍保留原文件供构建/换字体）。
 *
 * 用法：
 *   node scripts/build-plugin.mjs                  # 输出到 ../plugins/zcode-pet
 *   node scripts/build-plugin.mjs <输出父目录>      # 自定义
 *
 * 用法：先 `npm run build:rust`（或直接 `npm run build:plugin` 会先构建再打包）。
 */
import { cpSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const SRC_PLUGIN = join(ROOT, 'plugin');
const OUT_PARENT = resolve(process.argv[2] ?? join(ROOT, '..', 'plugins'));
const OUT = join(OUT_PARENT, 'zcode-pet');
const EXE_NAME = process.platform === 'win32' ? 'zcode-pet.exe' : 'zcode-pet';
const HOOK_EXE_NAME = process.platform === 'win32' ? 'zcode-pet-hook.exe' : 'zcode-pet-hook';
const EXE_SRC = join(ROOT, 'rust', 'target', 'release', EXE_NAME);
const HOOK_EXE_SRC = join(ROOT, 'rust', 'target', 'release', HOOK_EXE_NAME);

const fail = (message) => {
  console.error(`[build-plugin] ${message}`);
  process.exit(1);
};

// ---------- 前置检查：缺什么就直说，别产出一个半残插件 ----------

if (!existsSync(EXE_SRC)) {
  fail('找不到 Rust 主程序产物 rust/target/release/zcode-pet.exe，先运行 npm run build:rust');
}
if (!existsSync(HOOK_EXE_SRC)) {
  fail('找不到 Rust hook 产物 rust/target/release/zcode-pet-hook.exe，先运行 npm run build:rust');
}
if (!existsSync(join(ROOT, 'assets', 'config.default.jsonc'))) {
  fail('找不到 assets/config.default.jsonc');
}
if (
  !existsSync(join(ROOT, 'assets', 'webm')) ||
  readdirSync(join(ROOT, 'assets', 'webm')).filter((f) => f.endsWith('.webm')).length === 0
) {
  fail('找不到 assets/webm 素材（先跑素材转码脚本，见 README）');
}
if (!existsSync(join(ROOT, 'assets', 'ffmpeg', 'ffmpeg.exe'))) {
  fail('找不到随包 assets/ffmpeg/ffmpeg.exe（见 assets/ffmpeg/README.md）');
}
if (!existsSync(join(ROOT, 'assets', 'logo-glm.png'))) {
  fail('找不到 assets/logo-glm.png（设置页头像与托盘图标；先跑 npm run port:glm）');
}
const hooksSrc = join(SRC_PLUGIN, 'hooks', 'hooks.json');
if (!existsSync(hooksSrc)) {
  fail('找不到 plugin/hooks/hooks.json');
}
const hooksText = readFileSync(hooksSrc, 'utf8');
if (!hooksText.includes('zcode-pet-hook.exe')) {
  fail('plugin/hooks/hooks.json 未指向 zcode-pet-hook.exe（低延迟 hook 入口）');
}

// ---------- 清理输出目录 ----------

mkdirSync(OUT_PARENT, { recursive: true });
rmSync(OUT, { recursive: true, force: true });
mkdirSync(OUT, { recursive: true });

// ---------- 静态插件文件（清单 / 命令 / hooks） ----------

cpSync(join(SRC_PLUGIN, '.zcode-plugin'), join(OUT, '.zcode-plugin'), { recursive: true });
cpSync(join(SRC_PLUGIN, 'commands'), join(OUT, 'commands'), { recursive: true });
mkdirSync(join(OUT, 'hooks'), { recursive: true });
cpSync(hooksSrc, join(OUT, 'hooks', 'hooks.json'));

// ---------- 主程序 + 低延迟 hook 入口 ----------

cpSync(EXE_SRC, join(OUT, EXE_NAME));
cpSync(HOOK_EXE_SRC, join(OUT, HOOK_EXE_NAME));

// ---------- 随包素材（只拷运行期真正读的） ----------

const ASSETS = join(OUT, 'assets');
mkdirSync(ASSETS, { recursive: true });
cpSync(join(ROOT, 'assets', 'config.default.jsonc'), join(ASSETS, 'config.default.jsonc'));
cpSync(join(ROOT, 'assets', 'logo-glm.png'), join(ASSETS, 'logo-glm.png'));
cpSync(join(ROOT, 'assets', 'webm'), join(ASSETS, 'webm'), { recursive: true });
cpSync(join(ROOT, 'assets', 'ffmpeg'), join(ASSETS, 'ffmpeg'), { recursive: true });

const dirSize = (dir) => {
  let total = 0;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    total += entry.isDirectory() ? dirSize(path) : statSync(path).size;
  }
  return total;
};
const total = dirSize(OUT);
console.log(`[build-plugin] 已组装：${OUT}`);
console.log(
  `[build-plugin] 总计 ${(total / 1024 / 1024).toFixed(1)} MB（zcode-pet.exe + zcode-pet-hook.exe + assets + 插件清单）`,
);
