/**
 * 「换个动作」点播目录：动作名（= 素材文件名）+ 菜单显示用中文名。
 *
 * 为什么放 shared：右键菜单在渲染端（renderer/pet.ts）、托盘菜单在主进程（main/index.ts），
 * 两边必须展示同一份列表、同一套名字——放任何一端另一端都够不着。
 *
 * 为什么是手工清单而不是并集推导：菜单要的是**带中文名的固定目录**（用户点的是字，
 * 不是动画文件名），顺序即菜单顺序，想隐藏哪个/调整哪个都在这一处改。
 * 池子口径的演进见 ROADMAP 2026-10-23「换个动作」条目；走路（move-*）是位移素材，
 * 脱离漫游单播很怪，不进目录。
 *
 * 用户素材（5.4）经 mergeMenuActions 并入：内置条目（含中文名与人工顺序）在前，
 * 用户文件的新名字以文件名当 label 按序追加；与内置同名的用户素材复用内置条目
 * （同名本就走「用户优先」的文件解析，菜单无需两份）。
 */

export interface MenuAction {
  /** 动画名 = 素材文件名（不含扩展名）。 */
  anim: string;
  /** 菜单里显示的中文名。 */
  label: string;
}

export const MENU_ACTIONS: readonly MenuAction[] = [
  { anim: 'emotion-cheerful', label: '开心雀跃' },
  { anim: 'wave', label: '挥手' },
  { anim: 'emotion-starry', label: '星星眼' },
  { anim: 'emotion-shy', label: '害羞' },
  { anim: 'emotion-angry', label: '生气鼓鼓' },
  { anim: 'emotion-exasperated', label: '无语' },
  { anim: 'emotion-frightened', label: '吓一跳' },
  { anim: 'emotion-confused', label: '疑惑歪头' },
  { anim: 'emotion-serious', label: '严肃脸' },
  { anim: 'jump', label: '蹦一下' },
  { anim: 'look', label: '东张西望' },
  { anim: 'land-recover', label: '落地站稳' },
  { anim: 'throw-start', label: '蓄力一抛' },
  { anim: 'sleep-enter', label: '打瞌睡' },
  { anim: 'sleep-loop', label: '睡死过去' },
  { anim: 'wake', label: '睡醒起身' },
  { anim: 'reviewing', label: '埋头查看' },
];

/**
 * 内置目录 ∪ 用户动画名 → 完整点播目录。
 *   - 与内置同名的用户动画：跳过（复用内置条目，label 保留中文名）；
 *   - 新名字：以动画名（=文件名）当 label，按 locale 序追加在内置目录之后；
 *   - base 是只读常量，绝不被改动。
 */
export function mergeMenuActions(base: readonly MenuAction[], userAnims: readonly string[]): MenuAction[] {
  const known = new Set(base.map((a) => a.anim));
  const extra = [...new Set(userAnims)]
    .filter((anim) => anim && !known.has(anim))
    .sort((a, b) => a.localeCompare(b))
    .map((anim) => ({ anim, label: anim }));
  return [...base, ...extra];
}

/**
 * 功能位动画的中文名（只服务设置页「动画与形象」清单的 label 列）。
 *
 * 为什么不进 MENU_ACTIONS：idle/working/waiting/fail 是工作状态档、throw-loop 是
 * 拖拽飞行循环、move-* 是位移素材——脱离状态机单播观感很怪，不该出现在「换个动作」
 * 点播目录里；但清单显示的是**当前角色引用的全部**动画，没有中文名就是一张纯英文卡
 * （2026-10-27 用户点名过）。所以单独一张表：进清单、不进点播目录。
 */
export const FUNCTIONAL_ANIM_LABELS: Readonly<Record<string, string>> = {
  idle: '待机呼吸',
  working: '埋头工作',
  waiting: '等待批准',
  fail: '出错懊恼',
  'throw-loop': '被拎起来（飞行循环）',
  'move-left': '向左走',
  'move-right': '向右走',
};
