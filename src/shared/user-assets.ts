/**
 * 用户素材层的纯逻辑（5.4 自定义动画 / 人物套件）：文件名 ⇄ 动画名、套件目录名约定。
 *
 * 为什么放 shared：目录约定是主进程（扫描/服务）与文档/测试共用的契约，
 * 藏在 main 里没法单测；这里只做字符串变换，不碰 fs（读盘在 src/main/user-assets.ts）。
 *
 * 目录约定（与 dsh-pet 的 pet pack 同款，适配单宠）：
 *   <userData>/animations/              散装动作，永远生效
 *   <userData>/pets/<套件名>-animation/  整套素材，配置 assetPack 选用其一
 * 动画名 = webm 文件名去扩展名；解析顺序散装 → 套件 → 内置，同名用户优先。
 */

/**
 * 套件名合法性：非空、不以点开头（挡 `..`/隐藏目录）、不含路径分隔符与盘符冒号。
 * 这一层挡的是「配置里手写穿越路径」——套件名最终要拼进目录路径，坏名字必须在这里死掉。
 */
export function packDirName(pack: string): string | null {
  const name = pack.trim();
  if (!name || name.startsWith('.') || /[/\\:]/.test(name)) return null;
  return `${name}-animation`;
}

/** 目录名 → 套件名（去 `-animation` 后缀）；不符合约定的目录不是套件，返回 null。 */
export function packNameFromDir(dir: string): string | null {
  const m = /^(.+)-animation$/.exec(dir);
  if (!m) return null;
  const name = m[1];
  // 名字必须能反过来拼出合法目录名（`.animation`/`..-animation` 这类在此被拒）
  return packDirName(name) === dir ? name : null;
}

/**
 * 目录文件名列表 → 动画名列表：只留 webm（扩展名大小写不限）、去扩展名、去空名、
 * 去重、按显示序排序。排序保证「换个动作」目录在两次扫描间不跳序。
 */
export function webmStems(files: readonly string[]): string[] {
  const stems = new Set<string>();
  for (const f of files) {
    if (!f.toLowerCase().endsWith('.webm')) continue;
    const stem = f.slice(0, -5);
    if (stem) stems.add(stem);
  }
  return [...stems].sort((a, b) => a.localeCompare(b));
}

/**
 * 动画名是否可用作文件名（删除/预览等 IPC 入参的第一道校验）：
 * 不以点开头（挡 `..`/隐藏名），不含路径分隔符、盘符冒号与控制字符。
 * 中文名、内嵌点都合法（Windows 文件名本来就允许）。
 */
export function isAssetAnimName(name: string): boolean {
  return /^[^/\\:\x00-\x1f.]/.test(name) && !/[/\\:\x00-\x1f]/.test(name);
}

// ---------- 动画清单（设置页「动画与形象」） ----------

/** 设置页清单里一个动画的样子。 */
export interface AssetItem {
  anim: string;
  /** 内置点播目录的中文名；不在目录里（含全部用户动画）为 null，界面回落显示动画名。 */
  label: string | null;
  /** 实际解析到的来源，与 pet:// 回落链同序：散装 > 当前套件 > 内置。 */
  source: 'builtin' | 'loose' | 'pack';
  /** 顶掉了同名内置素材（散装/套件里存在同名文件，"换形象"就是这么发生的）。 */
  override: boolean;
}

/** 一个套件的概要（「当前形象」下拉用）。 */
export interface AssetPackInfo {
  name: string;
  /** 套件里的 webm 数量。 */
  count: number;
}

/** 设置页「动画与形象」分区的全部数据。 */
export interface AssetsInventory {
  /** 当前启用的套件名；空串 = 仅内置。 */
  activePack: string;
  packs: AssetPackInfo[];
  items: AssetItem[];
}

/**
 * 配置的 animations 段（+点播目录等附加名单）里引用到的全部动画名。
 *
 * 这是「内置角色清单」的定义来源：以"配置引用了谁"为准，而不是扫目录全量——
 * 目录里可能混入未被引用的文件（原鱼素材曾因此在清单里露脸，2026-10-27 已整体
 * 迁出 `assets/webm` 至仓库 `legacy/fish-webm/` 留档）。口径本身保留：将来目录再
 * 混入杂物不外漏，用户层配置点名了某个内置素材它也自然出现（引用即生效）。
 */
export function referencedAnimNames(
  animations: {
    idle: string;
    turn: string;
    drag: string;
    moveLeft: string;
    moveRight: string;
    clickResponses: string[];
    randomActions: string[];
    noMirror: string[];
    events: Record<string, string>;
  },
  extras: readonly string[] = [],
): string[] {
  const names = new Set<string>([
    animations.idle,
    animations.turn,
    animations.drag,
    animations.moveLeft,
    animations.moveRight,
    ...animations.clickResponses,
    ...animations.randomActions,
    ...animations.noMirror,
    ...Object.values(animations.events),
    ...extras,
  ]);
  names.delete('');
  return [...names];
}

/**
 * 三层来源 → 展示清单。内置名字排前（认脸方便），同名被用户素材顶掉时条目留在内置
 * 区但 source/override 标注实际来源；散装、套件各自的独有名字按序追加。
 * 纯函数：扫描在 main（UserAssets.inventory），这里只做并集与标注，好钉测试。
 */
export function buildAssetItems(
  builtin: readonly string[],
  loose: readonly string[],
  pack: readonly string[],
  labels: ReadonlyMap<string, string>,
): AssetItem[] {
  const looseSet = new Set(loose);
  const packSet = new Set(pack);
  // 实际生效来源与 pet:// 回落链同序：散装 > 套件 > 内置——条目排在内置区（认脸方便），
  // 但 source/override 必须说真话：同名被用户素材顶掉时来源就是用户那层
  const effSource = (anim: string): AssetItem['source'] =>
    looseSet.has(anim) ? 'loose' : packSet.has(anim) ? 'pack' : 'builtin';
  const items: AssetItem[] = [];
  const seen = new Set<string>();
  const push = (anim: string): void => {
    if (seen.has(anim)) return;
    seen.add(anim);
    const source = effSource(anim);
    items.push({
      anim,
      label: labels.get(anim) ?? null,
      source,
      override: source !== 'builtin' && builtin.includes(anim),
    });
  };
  for (const a of builtin) push(a);
  for (const a of loose) push(a);
  for (const a of pack) push(a);
  return items;
}
