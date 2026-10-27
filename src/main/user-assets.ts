/**
 * 用户素材层的落盘侧（node/Electron 主进程专用，5.4 自定义动画 / 人物套件）。
 *
 * 两个用户目录（约定见 shared/user-assets.ts 头注释）：
 *   <userData>/animations/              散装动作，永远生效
 *   <userData>/pets/<套件名>-animation/  整套素材，配置 assetPack 选用其一
 *
 * 服务与扫描是两条独立链路，刻意不共享缓存：
 *   - **服务**（webmRoots）：pet:// 协议每请求即时查盘——用户往目录丢新文件立刻能播，
 *     不需要任何重扫/监听（Chromium HTTP 缓存已整体禁用，无缓存陈旧问题）；
 *   - **扫描**（rescan）：只为「换个动作」目录与设置页下拉服务，读的是"有哪些名字"，
 *     在启动与每次 pushConfig（保存/重载/恢复默认）时跑一遍就够。
 *
 * 设置页的导入/删除也走这里（文件拷贝与删除），成功后由调用方 pushConfig 刷新两侧。
 * 删除套件必须用 removeTree 而不是 fs.rm：本机 rmSync 对中文用户名路径会"静默假成功"
 * （详见 src/main/remove-tree.ts 头注释）。
 */
import { existsSync, readdirSync, mkdirSync, copyFileSync, unlinkSync } from 'node:fs';
import { join, basename } from 'node:path';

import {
  buildAssetItems,
  isAssetAnimName,
  packDirName,
  packNameFromDir,
  webmStems,
  type AssetsInventory,
} from '../shared/user-assets.ts';
import { removeTree } from './remove-tree.ts';

/** 单个导入结果（导入动画/导入套件共用的口径）。 */
export interface ImportResult {
  imported: number;
  /** 覆盖了已有同名文件的数量（重复导入同一素材 = 更新，不算失败）。 */
  replaced: number;
  /** 跳过（非 webm / 名字不可用）的数量。 */
  skipped: number;
}

export class UserAssets {
  private readonly looseDir: string;
  private readonly petsDir: string;
  private readonly builtinDir: string;
  /** 最近一次扫描出的可点播用户动画名（散装 ∪ 当前套件；内置在目录合并时另算）。 */
  private anims: string[] = [];
  /** 告警去重：套件目录缺失只点名一次，别在每次 webm 请求里刷屏。 */
  private warnedPacks = new Set<string>();

  constructor(userDataDir: string, builtinDir: string) {
    this.looseDir = join(userDataDir, 'animations');
    this.petsDir = join(userDataDir, 'pets');
    this.builtinDir = builtinDir;
  }

  /** 散装动作目录（设置页「打开素材文件夹」用）。 */
  get looseAnimationDir(): string {
    return this.looseDir;
  }

  /** 最近一次扫描的可点播用户动画名（托盘/右键「换个动作」目录的数据源之一）。 */
  get userAnims(): string[] {
    return this.anims;
  }

  /**
   * 重扫：套件列表 + 可点播动画名（散装 ∪ 当前套件）。
   * 在启动与每次配置推送（pushConfig）时调用——动画名进了目录才有得点，
   * 套件列表则是设置页下拉的数据源。
   */
  rescan(assetPack: string): void {
    const activeDir = this.activePackDir(assetPack, false);
    const names = new Set([...this.scanWebmDir(this.looseDir)]);
    if (activeDir) for (const n of this.scanWebmDir(activeDir)) names.add(n);
    this.anims = [...names].sort((a, b) => a.localeCompare(b));
  }

  /** 现扫套件名列表（设置页下拉用；独立于 rescan，打开设置页就能看到刚丢进来的目录）。 */
  listAssetPacks(): string[] {
    return this.packDirs().map(([name]) => name);
  }

  /**
   * 设置页「动画与形象」的完整数据：内置/散装/当前套件三层并成展示清单
   * （buildAssetItems 纯函数），外加套件列表（带动作数）。
   *
   * builtinNames 由调用方给（**当前配置引用的动画** ∪ 点播目录，见
   * shared/user-assets.ts 的 referencedAnimNames）——不扫 assets/webm 全目录，
   * 清单永远只认"当前角色实际引用"的素材（原鱼素材曾因扫全目录在清单露脸，
   * 2026-10-27 已迁出至仓库 legacy/fish-webm/；本口径作为防线保留）。
   */
  inventory(assetPack: string, labels: ReadonlyMap<string, string>, builtinNames: readonly string[]): AssetsInventory {
    const activeDir = this.activePackDir(assetPack, false);
    return {
      activePack: assetPack.trim(),
      packs: this.packDirs().map(([name, dir]) => ({ name, count: this.scanWebmDir(dir).length })),
      items: buildAssetItems(
        builtinNames,
        this.scanWebmDir(this.looseDir),
        activeDir ? this.scanWebmDir(activeDir) : [],
        labels,
      ),
    };
  }

  /**
   * webm 解析根列表（散装 → 当前套件；内置根由调用方追加在最后）。
   * pet:// 每次请求都会进来查，所以只做 existsSync 不做缓存——丢新文件立即生效。
   */
  webmRoots(assetPack: string): string[] {
    const roots = [this.looseDir];
    const dir = this.activePackDir(assetPack, true);
    if (dir) roots.push(dir);
    return roots;
  }

  /** 确保散装目录存在并返回路径（设置页「打开素材文件夹」：首次点开顺手建好）。 */
  ensureLooseDir(): string {
    try {
      mkdirSync(this.looseDir, { recursive: true });
    } catch (err) {
      console.warn('[zcode-pet] 创建用户素材目录失败：', err);
    }
    return this.looseDir;
  }

  /**
   * 导入散装动画（设置页「导入动画…」）：拷进 animations/，扩展名统一成小写 .webm
   * （webmStems 认大小写，但服务层拼接的是 `<名>.webm`，别让 `.WEBM` 文件在
   * 大小写敏感的文件系统上失踪）。同名覆盖（重复导入 = 更新）。
   */
  importLoose(files: readonly string[]): ImportResult {
    return this.copyWebmInto(this.ensureLooseDir(), files);
  }

  /**
   * 导入形象套件（设置页「导入形象套件…」）：目录名即套件名，目录下的 webm 平铺拷入
   * pets/<套件名>-animation/（已存在的套件合并覆盖）。名字非法/没有 webm 抛错，
   * 错误文案直接给设置页展示。
   */
  importPack(dir: string): { pack: string } & ImportResult {
    const name = basename(dir);
    const dirName = packDirName(name);
    if (!dirName) {
      throw new Error(`套件名「${name}」不可用：不能以点开头、不能包含 / \\ : 等字符，改一下文件夹名再导入`);
    }
    const target = join(this.petsDir, dirName);
    mkdirSync(target, { recursive: true });
    const result = this.copyWebmInto(
      target,
      readdirSync(dir).map((f) => join(dir, f)),
    );
    if (result.imported === 0 && result.replaced === 0) {
      throw new Error(`目录「${name}」里没有 webm 素材（套件目录下平铺放 .webm，不支持子目录）`);
    }
    return { pack: name, ...result };
  }

  /**
   * 删除一个散装动画。返回 false = 没这个文件或删了还在（Windows 文件被播放器占用时
   * unlink 会失败——按"可能正在播放"提示用户稍后再删）。
   */
  deleteLooseAnim(anim: string): boolean {
    if (!isAssetAnimName(anim)) return false;
    const file = join(this.looseDir, `${anim}.webm`);
    if (!existsSync(file)) return false;
    try {
      unlinkSync(file);
    } catch {
      return false;
    }
    return !existsSync(file);
  }

  /** 删除套件里的单个动画（只对当前启用套件开放——清单里只显示它的动作）。 */
  deletePackAnim(pack: string, anim: string): boolean {
    if (!isAssetAnimName(anim)) return false;
    const dir = this.packDirOf(pack);
    if (!dir) return false;
    const file = join(dir, `${anim}.webm`);
    if (!existsSync(file)) return false;
    try {
      unlinkSync(file);
    } catch {
      return false;
    }
    return !existsSync(file);
  }

  /** 删除整套套件（removeTree：中文路径下 fs.rm 有静默假成功的前科，删完复核）。 */
  async deletePack(pack: string): Promise<boolean> {
    const dir = this.packDirOf(pack);
    if (!dir || !existsSync(dir)) return false;
    await removeTree(dir);
    if (existsSync(dir)) {
      console.warn(`[zcode-pet] 套件删除未生效（下次启动重试）：${dir}`);
      return false;
    }
    return true;
  }

  /**
   * 动画名当前能否解析到文件（设置页「预览」的门卫）：散装 → 当前套件 → 内置。
   * 返回实际来源；哪层都没有返回 null（预览不播、清单该刷新了）。
   */
  animSource(anim: string, assetPack: string): 'loose' | 'pack' | 'builtin' | null {
    if (!isAssetAnimName(anim)) return null;
    const name = `${anim}.webm`;
    if (existsSync(join(this.looseDir, name))) return 'loose';
    const packDir = this.activePackDir(assetPack, false);
    if (packDir && existsSync(join(packDir, name))) return 'pack';
    if (existsSync(join(this.builtinDir, name))) return 'builtin';
    return null;
  }

  /** 套件名 → 套件目录（不校验存在性；名字非法返回 null）。 */
  private packDirOf(pack: string): string | null {
    const dirName = packDirName(pack ?? '');
    return dirName ? join(this.petsDir, dirName) : null;
  }

  /** 现扫套件目录列表 [(套件名, 目录路径)]，按套件名排序。 */
  private packDirs(): Array<[string, string]> {
    if (!existsSync(this.petsDir)) return [];
    try {
      const pairs = readdirSync(this.petsDir, { withFileTypes: true })
        .filter((e) => e.isDirectory())
        .map((e) => {
          const name = packNameFromDir(e.name);
          return name ? ([name, join(this.petsDir, e.name)] as [string, string]) : null;
        })
        .filter((p): p is [string, string] => p !== null);
      const seen = new Set<string>();
      return pairs
        .filter(([name]) => (seen.has(name) ? false : (seen.add(name), true)))
        .sort((a, b) => a[0].localeCompare(b[0]));
    } catch (err) {
      console.warn('[zcode-pet] 扫描套件目录失败（设置页套件列表可能不全）：', err);
      return [];
    }
  }

  /**
   * 配置的套件名 → 套件目录。名字非法（穿越/盘符）或目录不存在 → null；
   * warn=true 时对「配置了但目录不存在」点名告警（每套件一次，防请求级刷屏）。
   */
  private activePackDir(assetPack: string, warn: boolean): string | null {
    const dir = this.packDirOf(assetPack);
    if (!dir) return null;
    if (existsSync(dir)) return dir;
    if (warn && !this.warnedPacks.has(basename(dir))) {
      this.warnedPacks.add(basename(dir));
      console.warn(`[zcode-pet] 配置的素材套件目录不存在，按「仅散装+内置」处理：${dir}`);
    }
    return null;
  }

  /** 读目录出动画名；目录不存在/读不了都按空处理（散装目录没有是常态）。 */
  private scanWebmDir(dir: string): string[] {
    if (!dir || !existsSync(dir)) return [];
    try {
      return webmStems(readdirSync(dir));
    } catch (err) {
      console.warn(`[zcode-pet] 扫描用户素材目录失败（该目录按空处理）：${dir}`, err);
      return [];
    }
  }

  /** 把一组文件拷进目标目录（只收 webm，扩展名归一为小写），同名覆盖。 */
  private copyWebmInto(targetDir: string, files: readonly string[]): ImportResult {
    const result: ImportResult = { imported: 0, replaced: 0, skipped: 0 };
    for (const src of files) {
      const name = basename(src);
      if (!name.toLowerCase().endsWith('.webm')) {
        result.skipped += 1;
        continue;
      }
      const stem = name.slice(0, -5);
      if (!isAssetAnimName(stem)) {
        result.skipped += 1;
        continue;
      }
      const dest = join(targetDir, `${stem}.webm`);
      if (existsSync(dest)) result.replaced += 1;
      try {
        copyFileSync(src, dest);
        result.imported += 1;
      } catch (err) {
        result.skipped += 1;
        console.warn(`[zcode-pet] 导入素材失败：${src}`, err);
      }
    }
    return result;
  }
}
